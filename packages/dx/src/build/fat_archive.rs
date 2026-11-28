use anyhow::{Context, Result};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

/// Stream the hotpatch dependency archive, publishing it only after every input succeeds.
pub(super) fn build_fat_archive(
    build_dir: &Path,
    rlibs: &[PathBuf],
    output: &Path,
) -> Result<(bool, Vec<PathBuf>)> {
    let mut archive_file =
        tempfile::NamedTempFile::new_in(output.parent().context("Archive path has no parent")?)
            .context("Failed to create temporary archive")?;
    let mut writer = ar::Builder::new(BufWriter::new(archive_file.as_file_mut()));
    let mut has_objects = false;
    let mut linker_rlibs = Vec::new();

    for rlib in rlibs {
        // Compiler/system rlibs (std, core, ...) stay in the regular linker inputs: they are
        // missing bitcode. Anything cargo built for this workspace lives in its build dir.
        //
        // https://github.com/rust-lang/rust/issues/94232#issuecomment-1048342201
        if !super::link::is_cargo_built_rlib(rlib, build_dir) {
            linker_rlibs.push(rlib.clone());
            continue;
        }

        let file = std::fs::File::open(rlib)
            .with_context(|| format!("Failed to open archive input {}", rlib.display()))?;
        let mut reader = ar::Archive::new(BufReader::new(file));
        let mut keep_linker_rlib = false;
        while let Some(entry) = reader.next_entry() {
            let entry = entry
                .with_context(|| format!("Failed to read archive input {}", rlib.display()))?;
            let name = std::str::from_utf8(entry.header().identifier())
                .context("Archive member name is not UTF-8")?;
            if name.ends_with(".rmeta") || entry.header().size() == 0 {
                continue;
            }
            // Preserve the existing whole-archive policy for native sidecar objects.
            if !(name.ends_with(".rcgu.o") || name.ends_with(".obj")) {
                keep_linker_rlib = true;
                continue;
            }
            writer
                .append(&entry.header().clone(), entry)
                .context("Failed to add object file to archive")?;
            has_objects = true;
        }
        if keep_linker_rlib {
            linker_rlibs.push(rlib.clone());
        }
    }

    writer
        .into_inner()
        .context("Failed to finalize archive")?
        .flush()
        .context("Failed to flush archive")?;
    archive_file
        .persist(output)
        .map_err(|error| error.error)
        .context("Failed to publish archive")?;
    Ok((has_objects, linker_rlibs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = ar::Builder::new(Vec::new());
        for (name, contents) in entries {
            let mut header = ar::Header::new(name.as_bytes().to_vec(), contents.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(1234);
            builder.append(&header, Cursor::new(contents)).unwrap();
        }
        builder.into_inner().unwrap()
    }

    #[test]
    fn streaming_preserves_member_bytes_order_headers_and_linker_fallbacks() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let first = workspace.join("first.rlib");
        let second = workspace.join("second.rlib");
        let compiler = root.path().join("compiler.rlib");
        std::fs::write(
            &first,
            archive(&[
                ("lib.rmeta", b"metadata"),
                ("first.rcgu.o", b"first object"),
                ("empty.rcgu.o", b""),
                ("native.dll", b"keep original rlib"),
            ]),
        )
        .unwrap();
        std::fs::write(&second, archive(&[("second.obj", b"second object")])).unwrap();
        let output = workspace.join("libdeps.a");
        let (has_objects, retained) = build_fat_archive(
            &workspace,
            &[first.clone(), compiler.clone(), second],
            &output,
        )
        .unwrap();
        assert!(has_objects);
        assert_eq!(retained, vec![first, compiler]);
        assert_eq!(
            std::fs::read(output).unwrap(),
            archive(&[
                ("first.rcgu.o", b"first object"),
                ("second.obj", b"second object"),
            ])
        );
    }

    #[test]
    fn failed_input_preserves_existing_cache_and_removes_temporary_output() {
        let root = tempfile::tempdir().unwrap();
        let valid = root.path().join("valid.rlib");
        let output = root.path().join("libdeps.a");
        std::fs::write(&valid, archive(&[("code.rcgu.o", b"object")])).unwrap();
        std::fs::write(&output, b"previous valid cache").unwrap();
        let missing = root.path().join("missing.rlib");
        assert!(build_fat_archive(root.path(), &[valid, missing], &output).is_err());
        assert_eq!(std::fs::read(output).unwrap(), b"previous valid cache");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[test]
    fn corrupt_archive_is_rejected_without_publishing_a_cache() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("corrupt.rlib");
        let output = root.path().join("libdeps.a");
        std::fs::write(&input, b"not an archive").unwrap();
        assert!(build_fat_archive(root.path(), &[input], &output).is_err());
        assert!(!output.exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn finished_archive_can_replace_an_existing_cache() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("code.rlib");
        let output = root.path().join("libdeps.a");
        let expected = archive(&[("code.rcgu.o", b"new object")]);
        std::fs::write(&input, &expected).unwrap();
        std::fs::write(&output, b"old cache").unwrap();
        build_fat_archive(root.path(), &[input], &output).unwrap();
        assert_eq!(std::fs::read(output).unwrap(), expected);
    }

    #[test]
    fn large_member_streams_without_changing_its_contents() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("large.rlib");
        let output = root.path().join("libdeps.a");
        let size = 16 * 1024 * 1024;
        let mut builder = ar::Builder::new(std::fs::File::create(&input).unwrap());
        builder
            .append(
                &ar::Header::new(b"large.rcgu.o".to_vec(), size),
                std::io::repeat(42).take(size),
            )
            .unwrap();
        drop(builder);
        build_fat_archive(root.path(), &[input], &output).unwrap();
        let mut reader = ar::Archive::new(std::fs::File::open(output).unwrap());
        let mut entry = reader.next_entry().unwrap().unwrap();
        assert_eq!(entry.header().size(), size);
        let mut chunk = [0; 8192];
        let mut copied = 0;
        loop {
            let count = entry.read(&mut chunk).unwrap();
            if count == 0 {
                break;
            }
            assert!(chunk[..count].iter().all(|byte| *byte == 42));
            copied += count as u64;
        }
        assert_eq!(copied, size);
    }
}
