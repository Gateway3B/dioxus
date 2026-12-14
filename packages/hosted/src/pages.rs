//! Over-the-air pages: a newer web build, installed beside the one in the app bundle and served
//! from the next launch. The host itself (Rust, Kotlin, Swift) never changes this way; only the
//! page does, and only to a page made for this host.
//!
//! Turn them on in `Dioxus.toml` (`[hosted.page_updates]`: `endpoint`, `pubkey`, and a store
//! build's `variant`), which needs no code, or at run time with [`configure`] or
//! `HostConfig::with_page_updates`. The host then looks for a page at launch (and on [`check`]), downloads it and checks its signature against the app's key, and hands the archive
//! to [`install`]. An app with its own updater may fetch pages itself and call [`install`]. This
//! module keeps what was installed:
//!
//! - **Which page a launch serves** is decided once, at launch: the installed page if there is
//!   one, else the bundle's. A page installed while the app runs waits for the next launch.
//! - **A page that never comes up is dropped.** The page reports in once its first render is done
//!   (`POST /__g3/ready`). A new page gets [`TRIES`] launches to do that; after that it is
//!   rejected, never installed again, and the bundle's page is served.
//! - **A new host drops every installed page.** Pages are installed beside one bundle (told apart
//!   by its `index.html`, which names the build's hashed files); an app update brings its own,
//!   newer page.

pub use crate::page_updates::{PageUpdates, check, check_now, configure};

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

/// The protocol between a page and its host. A page made for another ABI is never offered to
/// this host. Bumped when a page could call the host for something an older host lacks.
pub const ABI: u32 = 1;

/// Launches an installed page gets to report in before it is rejected.
const TRIES: u32 = 2;

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct State {
    /// The bundled page the installs were made beside.
    #[serde(default)]
    host: String,
    /// The installed page a launch serves, by version.
    #[serde(default)]
    active: Option<String>,
    /// The active page has come up at least once.
    #[serde(default)]
    verified: bool,
    /// Launches of the active page that have not come up yet.
    #[serde(default)]
    tries: u32,
    /// Pages that never came up.
    #[serde(default)]
    rejected: Vec<String>,
}

/// The installed page this launch serves: its version and directory.
static LAUNCH: OnceLock<Option<(String, PathBuf)>> = OnceLock::new();

/// Guards the state file between the launch, an install and the page reporting in.
static LOCK: Mutex<()> = Mutex::new(());

/// The version of the installed page this launch serves, or `None` when it serves the bundle's.
pub fn serving() -> Option<String> {
    LAUNCH
        .get()
        .and_then(|launch| launch.as_ref())
        .map(|(version, _)| version.clone())
}

/// The installed page the next launch serves, or `None` for the bundle's.
pub fn installed() -> Option<String> {
    let root = root()?;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = load(&root);
    (Some(state.host) == host_id())
        .then_some(state.active)
        .flatten()
}

/// Pages that were installed and never came up. Do not offer them again.
pub fn rejected() -> Vec<String> {
    let Some(root) = root() else {
        return Vec::new();
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load(&root).rejected
}

/// Whether this host takes page updates: a release build with a bundled page, not one served by
/// `dx serve` or from `DIOXUS_HOSTED_WWW`.
pub fn supported() -> bool {
    root().is_some() && host_id().is_some()
}

/// Install `archive`, a zip of a web build's output (`index.html` at its root), as page
/// `version`, served from the next launch. Check its signature before calling this: whatever is
/// installed runs as the app.
pub fn install(version: &str, archive: &Path) -> Result<(), String> {
    let root = root().ok_or("This build does not take page updates")?;
    let host = host_id().ok_or("This build has no bundled page")?;
    if dir_name(version).is_none() {
        return Err(format!("{version:?} is not a page version"));
    }
    let staging = root.join(".staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| format!("Could not make {staging:?}: {e}"))?;
    if let Err(error) = unpack(archive, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    if !staging.join("index.html").is_file() {
        let _ = fs::remove_dir_all(&staging);
        return Err("The page archive has no index.html".into());
    }

    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = root.join(dir_name(version).expect("checked above"));
    // A page being served stays where it is until the next launch.
    if serving().as_deref() == Some(version) {
        let _ = fs::remove_dir_all(&staging);
        return Ok(());
    }
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&staging, &dir).map_err(|e| format!("Could not move the page into place: {e}"))?;
    let mut state = load(&root);
    if state.host != host {
        state = State {
            host,
            ..State::default()
        };
    }
    state.rejected.retain(|rejected| rejected != version);
    state.active = Some(version.to_string());
    state.verified = false;
    state.tries = 0;
    save(&root, &state)
}

/// Decide which page this launch serves. Called once, before the server starts.
pub(crate) fn startup() {
    LAUNCH.get_or_init(choose);
}

/// The page reported in: the page this launch serves is good.
pub(crate) fn mark_ready() {
    let (Some(version), Some(root)) = (serving(), root()) else {
        return;
    };
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = load(&root);
    if state.active.as_deref() == Some(version.as_str()) && !state.verified {
        state.verified = true;
        state.tries = 0;
        if let Err(error) = save(&root, &state) {
            tracing::warn!("dioxus-hosted: {error}");
        }
    }
}

/// `path` of the page this launch serves: `Some(None)` when that page lacks it, `None` when the
/// launch serves the bundle's page.
pub(crate) fn read(path: &str) -> Option<Option<Vec<u8>>> {
    let (_, dir) = LAUNCH.get()?.as_ref()?;
    Some(fs::read(dir.join(path)).ok())
}

fn choose() -> Option<(String, PathBuf)> {
    let root = root()?;
    let host = host_id()?;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = load(&root);
    if state.host != host {
        state = State {
            host,
            ..State::default()
        };
    }

    let mut serve = None;
    if let Some(version) = state.active.clone() {
        let dir = dir_name(&version).map(|name| root.join(name));
        match dir {
            Some(dir) if dir.join("index.html").is_file() => {
                if !state.verified && state.tries >= TRIES {
                    tracing::warn!(
                        "dioxus-hosted: page {version} never came up; serving the bundle's"
                    );
                    state.rejected.push(version);
                    state.active = None;
                } else {
                    if !state.verified {
                        state.tries += 1;
                    }
                    serve = Some((version, dir));
                }
            }
            _ => state.active = None,
        }
    }
    state.verified &= state.active.is_some();
    if let Err(error) = save(&root, &state) {
        tracing::warn!("dioxus-hosted: {error}");
    }

    // Everything but the page in use: earlier pages, and an install a launch cut short.
    let keep = serve.as_ref().map(|(_, dir)| dir.clone());
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && Some(&path) != keep.as_ref() {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    if let Some((version, _)) = &serve {
        tracing::info!("dioxus-hosted: serving installed page {version}");
    }
    serve
}

fn unpack(archive: &Path, into: &Path) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| format!("Could not open the page: {e}"))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|e| format!("The page is not a zip archive: {e}"))?;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| format!("The page archive is damaged: {e}"))?;
        let name = entry
            .enclosed_name()
            .ok_or("The page archive names a path outside it")?;
        let to = into.join(name);
        if entry.is_dir() {
            fs::create_dir_all(&to).map_err(|e| format!("Could not unpack the page: {e}"))?;
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Could not unpack the page: {e}"))?;
        }
        let mut out =
            fs::File::create(&to).map_err(|e| format!("Could not unpack the page: {e}"))?;
        io::copy(&mut entry, &mut out).map_err(|e| format!("Could not unpack the page: {e}"))?;
    }
    Ok(())
}

/// The directory a page version is kept in, or `None` for a version that could name a path.
fn dir_name(version: &str) -> Option<String> {
    let safe = !version.is_empty()
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        && !version.starts_with('.');
    safe.then(|| format!("page-{version}"))
}

fn load(root: &Path) -> State {
    fs::read(root.join("state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(root: &Path, state: &State) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| format!("Could not make {root:?}: {e}"))?;
    let partial = root.join("state.json.partial");
    let bytes = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
    fs::write(&partial, bytes).map_err(|e| format!("Could not save the page state: {e}"))?;
    fs::rename(&partial, root.join("state.json"))
        .map_err(|e| format!("Could not save the page state: {e}"))
}

/// The bundled page, told apart by its `index.html`, which names the build's hashed files.
fn host_id() -> Option<String> {
    static ID: OnceLock<Option<String>> = OnceLock::new();
    ID.get_or_init(|| {
        let index = crate::www::read_bundled("index.html")?;
        let mut hash: u64 = 0xcbf29ce484222325;
        for byte in index {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        Some(format!("{hash:016x}"))
    })
    .clone()
}

/// Where installed pages are kept, or `None` in a build that never installs one.
pub(crate) fn root() -> Option<PathBuf> {
    if crate::dev::DEVSERVER.is_some() || std::env::var_os("DIOXUS_HOSTED_WWW").is_some() {
        return None;
    }
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| data_dir().map(|dir| dir.join("dioxus-hosted").join("pages")))
        .clone()
}

/// The app's private files directory.
#[cfg(target_os = "android")]
fn data_dir() -> Option<PathBuf> {
    use jni::objects::{JObject, JString};

    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let context = unsafe { JObject::from_raw(ctx.context().cast()) };
    let dir = env
        .call_method(&context, "getFilesDir", "()Ljava/io/File;", &[])
        .ok()?
        .l()
        .ok()?;
    let path = env
        .call_method(&dir, "getAbsolutePath", "()Ljava/lang/String;", &[])
        .ok()?
        .l()
        .ok()?;
    let path: String = env.get_string(&JString::from(path)).ok()?.into();
    Some(PathBuf::from(path))
}

/// The app container's Application Support.
#[cfg(target_os = "ios")]
fn data_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support"))
}

/// The user's per-app data directory, under the app's bundle identifier.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }?;
    Some(base.join(crate::app_id()))
}

#[cfg(test)]
mod tests {
    use super::dir_name;

    #[test]
    fn versions_never_name_paths() {
        assert_eq!(dir_name("0.1.16").as_deref(), Some("page-0.1.16"));
        assert_eq!(
            dir_name("1.0.0-beta.2+sha").as_deref(),
            Some("page-1.0.0-beta.2+sha")
        );
        assert!(dir_name("../x").is_none());
        assert!(dir_name("a/b").is_none());
        assert!(dir_name("").is_none());
        assert!(dir_name(".hidden").is_none());
    }
}
