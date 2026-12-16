// Part of the code comes from the Tauri CLI https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-cli/src/icon.rs

use anyhow::Context;
use image::{
    DynamicImage, ExtendedColorType, ImageBuffer, ImageEncoder, Rgba,
    codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder},
    imageops::FilterType,
    open,
};
use resvg::{tiny_skia, usvg};
use xml::writer::{EmitterConfig, XmlEvent};

use std::{
    fs::{File, copy, create_dir_all, write},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

use crate::error::Result;

/// The image every platform's icons are drawn from.
pub(crate) enum Source {
    Svg(Box<resvg::usvg::Tree>),
    DynamicImage(DynamicImage),
}

impl Source {
    /// Picks the image to draw icons from: the first SVG among `icons`, or
    /// else the largest image that can be read (PNG, JPEG, WebP, ICO and the
    /// like). Missing files and entries meant for one platform only, such as
    /// `.icns`, are passed over, so one `[bundle] icon` list serves every
    /// platform whatever formats it holds.
    pub(crate) fn pick(icons: &[PathBuf]) -> Result<Self> {
        let present = || icons.iter().filter(|path| path.is_file());
        let is_svg = |path: &&PathBuf| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        };
        if let Some(path) = present().find(is_svg) {
            let data = std::fs::read(path)?;
            let mut fontdb = usvg::fontdb::Database::new();
            fontdb.load_system_fonts();
            let options = usvg::Options {
                fontdb: std::sync::Arc::new(fontdb),
                ..Default::default()
            };
            let tree = usvg::Tree::from_data(&data, &options)
                .with_context(|| format!("Failed to parse the icon {}", path.display()))?;
            return Ok(Self::Svg(Box::new(tree)));
        }
        let (_, path) = present()
            .filter_map(|path| {
                let (width, height) = image::image_dimensions(path).ok()?;
                Some((width.min(height), path))
            })
            .max_by_key(|(side, _)| *side)
            .context(
                "No icon is an SVG or an image dx can read. \
                 Give `[bundle] icon` an SVG, PNG, JPEG, WebP or ICO file.",
            )?;
        let image =
            open(path).with_context(|| format!("Failed to open the icon {}", path.display()))?;
        Ok(Self::DynamicImage(image))
    }

    /// A Windows `.ico` holding the icon at every size the shell asks for.
    pub(crate) fn ico(&self) -> Result<Vec<u8>> {
        use image::codecs::ico::{IcoEncoder, IcoFrame};
        let mut frames = Vec::new();
        for size in [16u32, 24, 32, 48, 64, 128, 256] {
            let image = self.resize_exact(size)?.into_rgba8();
            frames.push(
                IcoFrame::as_png(image.as_raw(), size, size, ExtendedColorType::Rgba8)
                    .context("Failed to encode an icon size")?,
            );
        }
        let mut out = Vec::new();
        IcoEncoder::new(&mut out)
            .encode_images(&frames)
            .context("Failed to write the .ico")?;
        Ok(out)
    }

    /// A macOS `.icns` holding the icon at every size Finder and the Dock ask
    /// for, 16 to 1024 pixels.
    pub(crate) fn icns(&self) -> Result<Vec<u8>> {
        let mut family = icns::IconFamily::new();
        // Pixel size and density: macOS takes a 1x and a 2x of each point size.
        for (pixels, density) in [
            (16u32, 1u32),
            (32, 2),
            (32, 1),
            (64, 2),
            (128, 1),
            (256, 2),
            (256, 1),
            (512, 2),
            (512, 1),
            (1024, 2),
        ] {
            let Some(kind) = icns::IconType::from_pixel_size_and_density(pixels, pixels, density)
            else {
                continue;
            };
            let image = icns::Image::from_data(
                icns::PixelFormat::RGBA,
                pixels,
                pixels,
                self.resize_exact(pixels)?.into_rgba8().into_raw(),
            )
            .context("Failed to make an icon size")?;
            family
                .add_icon_with_type(&image, kind)
                .context("Failed to add an icon size to the .icns")?;
        }
        let mut out = Vec::new();
        family
            .write(&mut out)
            .context("Failed to write the .icns")?;
        Ok(out)
    }

    /// The icon at `size` with no transparency, as iOS requires, and whether
    /// it had any. Transparent areas become white.
    pub(crate) fn opaque(&self, size: u32) -> Result<(image::RgbImage, bool)> {
        let image = self.resize_exact(size)?.into_rgba8();
        let transparent = image.pixels().any(|pixel| pixel[3] < u8::MAX);
        let mut flat = ImageBuffer::from_pixel(size, size, Rgba([255u8, 255, 255, 255]));
        image::imageops::overlay(&mut flat, &image, 0, 0);
        Ok((DynamicImage::ImageRgba8(flat).into_rgb8(), transparent))
    }

    fn resize_exact(&self, size: u32) -> Result<DynamicImage> {
        match self {
            Self::Svg(svg) => {
                let mut pixmap =
                    tiny_skia::Pixmap::new(size, size).context("Failed to create pixmap")?;
                // Fit the whole drawing in the square, centred.
                let (width, height) = (svg.size().width(), svg.size().height());
                let scale = size as f32 / width.max(height);
                let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
                    (size as f32 - width * scale) / 2.0,
                    (size as f32 - height * scale) / 2.0,
                );
                resvg::render(svg, transform, &mut pixmap.as_mut());
                let img_buffer = ImageBuffer::from_raw(size, size, pixmap.take())
                    .context("Failed to create image buffer from pixmap")?;
                Ok(DynamicImage::ImageRgba8(img_buffer))
            }
            Self::DynamicImage(i) if i.width() == i.height() => {
                Ok(i.resize_exact(size, size, FilterType::Lanczos3))
            }
            Self::DynamicImage(i) => {
                // Not square: fit it whole, centred on a transparent square.
                let fitted = i.resize(size, size, FilterType::Lanczos3).into_rgba8();
                let mut canvas = ImageBuffer::from_pixel(size, size, Rgba([0u8, 0, 0, 0]));
                let (x, y) = ((size - fitted.width()) / 2, (size - fitted.height()) / 2);
                image::imageops::overlay(&mut canvas, &fitted, x.into(), y.into());
                Ok(DynamicImage::ImageRgba8(canvas))
            }
        }
    }
}

#[derive(Debug)]
struct PngEntry {
    size: u32,
    out_path: PathBuf,
}

fn android_png_entries(out_dir: &Path) -> Result<Vec<PngEntry>> {
    struct AndroidEntry {
        name: &'static str,
        size: u32,
        foreground_size: u32,
    }

    let mut entries = Vec::new();

    let targets = vec![
        AndroidEntry {
            name: "hdpi",
            size: 49,
            foreground_size: 162,
        },
        AndroidEntry {
            name: "mdpi",
            size: 48,
            foreground_size: 108,
        },
        AndroidEntry {
            name: "xhdpi",
            size: 96,
            foreground_size: 216,
        },
        AndroidEntry {
            name: "xxhdpi",
            size: 144,
            foreground_size: 324,
        },
        AndroidEntry {
            name: "xxxhdpi",
            size: 192,
            foreground_size: 432,
        },
    ];

    for target in targets {
        let folder_name = format!("mipmap-{}", target.name);
        let out_folder = out_dir.join(&folder_name);

        create_dir_all(&out_folder).context("Can't create Android mipmap output directory")?;

        entries.push(PngEntry {
            out_path: out_folder.join("ic_launcher_foreground.png"),
            size: target.foreground_size,
        });
        entries.push(PngEntry {
            out_path: out_folder.join("ic_launcher_round.png"),
            size: target.size,
        });
        entries.push(PngEntry {
            out_path: out_folder.join("ic_launcher.png"),
            size: target.size,
        });
    }

    Ok(entries)
}

// Resize image and save it to disk.
fn resize_and_save_png(
    source: &Source,
    size: u32,
    file_path: &Path,
    bg_color: Option<Rgba<u8>>,
) -> Result<()> {
    let mut image = source.resize_exact(size)?;

    if let Some(bg_color) = bg_color {
        let mut bg_img = ImageBuffer::from_fn(size, size, |_, _| bg_color);
        image::imageops::overlay(&mut bg_img, &image, 0, 0);
        image = bg_img.into();
    }

    let mut out_file = BufWriter::new(File::create(file_path)?);
    write_png(image.as_bytes(), &mut out_file, size)?;
    Ok(out_file.flush()?)
}

// Encode image data as png with compression.
fn write_png<W: Write>(image_data: &[u8], w: W, size: u32) -> Result<()> {
    let encoder = PngEncoder::new_with_quality(w, CompressionType::Best, PngFilterType::Adaptive);
    encoder
        .write_image(image_data, size, size, ExtendedColorType::Rgba8)
        .map_err(anyhow::Error::from)?;
    Ok(())
}

// Copy Android VectorDrawable XML.
// This is used for Android 8.0+ (API 26+) to support vector drawables.
// Currently we only use one icon as the foreground and background at the same time
fn copy_android_vector_drawable_xml(path: &Path, out_dir: &Path) -> Result<()> {
    create_dir_all(out_dir.join("mipmap-anydpi-v26"))?;
    write(
        out_dir.join("mipmap-anydpi-v26").join("ic_launcher.xml"),
        include_bytes!(
            "../../assets/android/gen/app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml"
        ),
    )?;

    create_dir_all(out_dir.join("drawable"))?;
    copy(
        path,
        out_dir.join("drawable").join("ic_launcher_background.xml"),
    )?;
    create_dir_all(out_dir.join("drawable-v24"))?;
    copy(
        path,
        out_dir
            .join("drawable-v24")
            .join("ic_launcher_foreground.xml"),
    )?;
    Ok(())
}

// Generate Android VectorDrawable XML from SVG data.
// This is used for Android 8.0+ (API 26+) to support vector drawables.
// Now only supports simple SVG
// SVG file should follow the icon design specifications:
// https://developer.android.com/distribute/google-play/resources/icon-design-specifications
// Otherwise the generated VectorDrawable may not look as expected(scaled up).
// Currently we only use one icon as the foreground and background at the same time
fn gen_android_vector_drawable(tree: &resvg::usvg::Tree, out_dir: &Path) -> Result<()> {
    create_dir_all(out_dir.join("mipmap-anydpi-v26"))?;
    write(
        out_dir.join("mipmap-anydpi-v26").join("ic_launcher.xml"),
        include_bytes!(
            "../../assets/android/gen/app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml"
        ),
    )?;

    let mut buf = Vec::new();
    let mut xml = EmitterConfig::new()
        .perform_indent(true)
        .create_writer(&mut buf);

    let width = tree.size().width().to_string();
    let height = tree.size().height().to_string();

    xml.write(
        XmlEvent::start_element("vector")
            .attr(
                "xmlns:android",
                "http://schemas.android.com/apk/res/android",
            )
            .attr("xmlns:aapt", "http://schemas.android.com/aapt")
            .attr("android:width", "108dp")
            .attr("android:height", "108dp")
            .attr("android:viewportWidth", &width)
            .attr("android:viewportHeight", &height),
    )
    .context("Failed to write XML start element")?;

    // Here the recursive conversion node
    for node in tree.root().children() {
        usvg_node_to_vector_drawable(node, &mut xml)?;
    }

    xml.write(XmlEvent::end_element())
        .context("Failed to write XML end element")?;

    create_dir_all(out_dir.join("drawable"))?;
    write(
        out_dir.join("drawable").join("ic_launcher_background.xml"),
        &buf,
    )?;
    create_dir_all(out_dir.join("drawable-v24"))?;
    write(
        out_dir
            .join("drawable-v24")
            .join("ic_launcher_foreground.xml"),
        &buf,
    )?;
    Ok(())
}

fn usvg_node_to_vector_drawable<W: Write>(
    node: &usvg::Node,
    xml: &mut xml::writer::EventWriter<W>,
) -> Result<()> {
    match node {
        usvg::Node::Path(path) => {
            let data = svg_path_to_string(path.data());
            let fill_alpha = path
                .fill()
                .as_ref()
                .map(|f| f.opacity().get())
                .unwrap_or(1.0);
            let fill_alpha = (fill_alpha * 255.0).round() as u8;
            let fill = path
                .fill()
                .map(|f| {
                    match f.paint() {
                        usvg::Paint::Color(color) => {
                            format!(
                                "#{:02X}{:02X}{:02X}{:02X}",
                                fill_alpha, color.red, color.green, color.blue
                            )
                        }
                        _ => {
                            // Currently for gradients just uses black as a fallback
                            "#00000000".to_string()
                        }
                    }
                })
                .unwrap_or("#00000000".to_string());

            let fill_type = path
                .fill()
                .map(|f| match f.rule() {
                    usvg::FillRule::NonZero => "nonZero",
                    usvg::FillRule::EvenOdd => "evenOdd",
                })
                .unwrap_or("nonZero");

            let (stroke_color, stroke_width) = if let Some(stroke) = path.stroke() {
                let color = match stroke.paint() {
                    usvg::Paint::Color(color) => {
                        let alpha = (stroke.opacity().get() * 255.0).round() as u8;
                        format!(
                            "#{:02X}{:02X}{:02X}{:02X}",
                            alpha, color.red, color.green, color.blue
                        )
                    }
                    _ => "#00000000".to_string(),
                };
                let width = stroke.width().get();
                (color, width)
            } else {
                ("#00000000".to_string(), 0.0)
            };

            let stroke_width_str = stroke_width.to_string();

            let mut elem = XmlEvent::start_element("path")
                .attr("android:pathData", &data)
                .attr("android:fillColor", &fill)
                .attr("android:fillType", fill_type);

            if stroke_width > 0.0 {
                elem = elem
                    .attr("android:strokeWidth", &stroke_width_str)
                    .attr("android:strokeColor", &stroke_color);
            }

            xml.write(elem)
                .context("Failed to write XML path element")?;
            xml.write(XmlEvent::end_element())
                .context("Failed to write XML end element")?;
        }
        usvg::Node::Group(group) => {
            for child in group.children() {
                usvg_node_to_vector_drawable(child, xml)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn svg_path_to_string(path: &tiny_skia::Path) -> String {
    use tiny_skia::PathSegment;
    let mut s = String::new();
    for event in path.segments() {
        match event {
            PathSegment::MoveTo(p) => s += &format!("M {} {} ", p.x, p.y),
            PathSegment::LineTo(p) => s += &format!("L {} {} ", p.x, p.y),
            PathSegment::QuadTo(p1, p) => s += &format!("Q {} {} {} {} ", p1.x, p1.y, p.x, p.y),
            PathSegment::CubicTo(p1, p2, p) => {
                s += &format!("C {} {} {} {} {} {} ", p1.x, p1.y, p2.x, p2.y, p.x, p.y)
            }
            PathSegment::Close => s += "Z ",
        }
    }
    s.trim().to_string()
}
// Resize artwork into the adaptive-icon safe zone (~66% of the 108dp layer),
// centered on a full-bleed background scaled from the same artwork.
fn resize_and_save_adaptive_layer(source: &Source, size: u32, file_path: &Path) -> Result<()> {
    // Background: full-bleed artwork (fills whatever the mask leaves visible)
    let bg = source.resize_exact(size)?;

    // Foreground content: fit inside the 72dp safe circle (68dp with margin)
    let inner = (size as f32 * 0.68) as u32;
    let fg = source.resize_exact(inner)?;

    let mut canvas = bg.to_rgba8();
    let offset = ((size - inner) / 2) as i64;
    image::imageops::overlay(&mut canvas, &fg.to_rgba8(), offset, offset);

    let mut out_file = BufWriter::new(File::create(file_path)?);
    write_png(canvas.as_raw(), &mut out_file, size)?;
    Ok(out_file.flush()?)
}

// Generate Android icons from a given icon path and output directory.
pub fn gen_android_icons(icon: &[String], out_dir: &Path) -> Result<()> {
    tracing::info!("Generating Android icons Started");

    // An Android VectorDrawable XML is used as it is.
    for p in icon.iter() {
        let path = Path::new(p);
        let is_xml = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("xml"));
        if path.exists() && is_xml {
            copy_android_vector_drawable_xml(path, out_dir)?;
            tracing::info!(
                "Found Android VectorDrawable XML icon: {}. Copy finished",
                p
            );
            return Ok(());
        }
    }
    // Anything else is drawn from: an SVG, or the largest image in the list.
    let paths: Vec<PathBuf> = icon.iter().map(PathBuf::from).collect();
    let source = Source::pick(&paths)?;

    // For SVG generate Android VectorDrawable XML
    if let Source::Svg(tree) = &source {
        gen_android_vector_drawable(tree, out_dir)?;
        tracing::info!("Found SVG icon. Generated Android VectorDrawable XML.");
    }

    // For any icon file, generate PNG icons
    let mut entries = android_png_entries(out_dir)?;

    // Generate the adaptive-icon BACKGROUND layer: full-bleed artwork.
    // Nothing else generates it, but the adaptive-icon XML references it,
    // so without this the background resolves to a default white resource.
    for (dpi, size) in [
        ("mdpi", 108u32),
        ("hdpi", 162),
        ("xhdpi", 216),
        ("xxhdpi", 324),
        ("xxxhdpi", 432),
    ] {
        entries.push(PngEntry {
            size,
            out_path: out_dir
                .join(format!("mipmap-{dpi}"))
                .join("ic_launcher_background.png"),
        });
    }

    for entry in &entries {
        let is_foreground = entry
            .out_path
            .file_name()
            .map(|n| n == "ic_launcher_foreground.png")
            .unwrap_or(false);

        if is_foreground {
            // shrink into safe zone, composited over full-bleed background of the same art
            resize_and_save_adaptive_layer(&source, entry.size, &entry.out_path)?;
        } else {
            // background + legacy icons: full-bleed
            resize_and_save_png(&source, entry.size, &entry.out_path, None)?;
        }
        // console output is a bit too much
        // tracing::info!(
        //     "Generated Android PNG icon: {} ({}x{})",
        //     entry.out_path.display(),
        //     entry.size,
        //     entry.size
        // );
    }
    // Write the adaptive icon descriptor for the PNG path. The scaffold's
    // default XML references @drawable layers which are NOT regenerated when
    // a custom icon is set (only the SVG/XML path writes them), so without
    // this the background resolves to the stale default WHITE drawable.
    // The SVG path made this folder already; a raster icon gets here without it.
    create_dir_all(out_dir.join("mipmap-anydpi-v26"))?;
    let adaptive_xml = r#"<?xml version="1.0" encoding="utf-8"?>
            <adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
                <background android:drawable="@mipmap/ic_launcher_background"/>
                <foreground android:drawable="@mipmap/ic_launcher_foreground"/>
            </adaptive-icon>
            "#;
    write(
        out_dir.join("mipmap-anydpi-v26").join("ic_launcher.xml"),
        adaptive_xml,
    )?;
    tracing::info!("Generating Android icons Finished");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" fill="#173c34"/></svg>"##;

    fn png(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
        let path = dir.join(name);
        ImageBuffer::from_pixel(width, height, Rgba([200u8, 30, 30, 255]))
            .save(&path)
            .unwrap();
        path
    }

    #[test]
    fn a_png_alone_makes_every_android_icon() {
        let dir = tempfile::tempdir().unwrap();
        let icon = png(dir.path(), "icon.png", 256, 256);
        let res = dir.path().join("res");
        gen_android_icons(&[icon.display().to_string()], &res).unwrap();
        assert!(res.join("mipmap-anydpi-v26/ic_launcher.xml").is_file());
        for density in ["mdpi", "hdpi", "xhdpi", "xxhdpi", "xxxhdpi"] {
            for file in ["ic_launcher.png", "ic_launcher_round.png", "ic_launcher_foreground.png", "ic_launcher_background.png"] {
                assert!(res.join(format!("mipmap-{density}")).join(file).is_file(), "{density}/{file}");
            }
        }
    }

    #[test]
    fn an_svg_wins_over_images_and_the_largest_image_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let small = png(dir.path(), "small.png", 32, 32);
        let large = png(dir.path(), "large.png", 512, 512);
        let svg = dir.path().join("icon.svg");
        std::fs::write(&svg, SVG).unwrap();
        let missing = dir.path().join("gone.icns");

        let picked = Source::pick(&[small.clone(), missing.clone(), large.clone()]).unwrap();
        assert!(matches!(picked, Source::DynamicImage(ref image) if image.width() == 512));
        let picked = Source::pick(&[small, large, svg]).unwrap();
        assert!(matches!(picked, Source::Svg(_)));
        assert!(Source::pick(&[missing]).is_err());
    }

    #[test]
    fn an_ico_is_made_from_any_source() {
        let dir = tempfile::tempdir().unwrap();
        let svg = dir.path().join("icon.svg");
        std::fs::write(&svg, SVG).unwrap();
        let ico = Source::pick(&[svg]).unwrap().ico().unwrap();
        let path = dir.path().join("icon.ico");
        std::fs::write(&path, ico).unwrap();
        // The decoder reads the largest size in the file.
        assert_eq!(image::image_dimensions(&path).unwrap(), (256, 256));
    }

    #[test]
    fn an_icns_is_made_from_any_source_at_every_size() {
        let dir = tempfile::tempdir().unwrap();
        let svg = dir.path().join("icon.svg");
        std::fs::write(&svg, SVG).unwrap();
        let icns = Source::pick(&[svg]).unwrap().icns().unwrap();
        let family = icns::IconFamily::read(std::io::Cursor::new(icns)).unwrap();
        let mut sizes: Vec<u32> = family
            .available_icons()
            .iter()
            .map(|kind| kind.pixel_width())
            .collect();
        sizes.sort_unstable();
        sizes.dedup();
        assert_eq!(sizes, [16, 32, 64, 128, 256, 512, 1024]);
    }

    #[test]
    fn an_image_that_is_not_square_is_fitted_not_stretched() {
        let dir = tempfile::tempdir().unwrap();
        let wide = png(dir.path(), "wide.png", 200, 100);
        let fitted = Source::pick(&[wide]).unwrap().resize_exact(100).unwrap().into_rgba8();
        assert_eq!(fitted.dimensions(), (100, 100));
        assert_eq!(fitted.get_pixel(50, 50)[3], 255, "the image is in the middle");
        assert_eq!(fitted.get_pixel(50, 5)[3], 0, "with clear bands above and below");
    }

    #[test]
    fn an_ios_icon_loses_its_transparency() {
        let dir = tempfile::tempdir().unwrap();
        let wide = png(dir.path(), "wide.png", 200, 100);
        let (flat, transparent) = Source::pick(&[wide]).unwrap().opaque(100).unwrap();
        assert!(transparent);
        assert_eq!(flat.get_pixel(50, 5).0, [255, 255, 255]);
        let square = png(dir.path(), "square.png", 64, 64);
        assert!(!Source::pick(&[square]).unwrap().opaque(100).unwrap().1);
    }
}
