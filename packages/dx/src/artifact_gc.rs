//! Clean up stale build artifacts in the cargo folders dx builds into.
//!
//! Cargo never deletes old build variants. Whenever a crate's hash changes (a profile edit,
//! different features or flags, a dependency bump), cargo writes a full new copy and keeps the
//! old one forever. Over weeks this fills `target` with copies nothing will use again.
//!
//! dx sees every unit cargo uses in a build, including the ones it reuses without rebuilding.
//! We record those hashes with a last-used time in `<dir>/.dx-gc.json`, and about once a day
//! delete anything in that folder that no build has used or rewritten in `DX_GC_DAYS` days
//! (default 7, `0` turns this off). Deleting too much only costs a rebuild.
//!
//! Only dx's own platform profiles (`desktop-dev`, `wasm-release`, ...) are cleaned. The plain
//! `dev`/`release` folders are shared with cargo and rust-analyzer, whose builds dx can't see.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MANIFEST: &str = ".dx-gc.json";
const DEFAULT_DAYS: u64 = 7;
const GC_INTERVAL: u64 = 24 * 60 * 60;
const DAY: u64 = 24 * 60 * 60;

/// Hashes used by builds in one folder, and when the folder was last cleaned.
#[derive(Serialize, Deserialize, Default)]
struct Manifest {
    #[serde(default)]
    last_gc: u64,
    #[serde(default)]
    used: BTreeMap<String, u64>,
}

/// Collects the unit hashes one cargo build used.
pub(crate) struct UsageRecorder {
    roots: Vec<PathBuf>,
    used: HashMap<PathBuf, HashSet<String>>,
}

impl UsageRecorder {
    /// `profile_dir` is cargo's folder name for the profile, `target_dir` the cargo target dir.
    /// Returns `None` when this build's folders aren't dx's to clean, or cleaning is off.
    pub(crate) fn new(target_dir: &Path, triple: &str, profile: &str) -> Option<Self> {
        if keep_days() == 0 || matches!(profile, "dev" | "release" | "test" | "bench") {
            return None;
        }

        let roots = [
            target_dir.join(triple).join(profile),
            target_dir.join(profile),
        ]
        .into_iter()
        .map(|root| dunce::canonicalize(&root).unwrap_or(root))
        .collect();

        Some(Self {
            roots,
            used: HashMap::new(),
        })
    }

    pub(crate) fn record_artifact(&mut self, artifact: &cargo_metadata::Artifact) {
        for file in &artifact.filenames {
            self.record_path(file.as_std_path());
        }
    }

    pub(crate) fn record_path(&mut self, path: &Path) {
        let Some((root, rel)) = self.split_root(path) else {
            return;
        };

        let mut hashes: Vec<String> = rel
            .components()
            .filter_map(|c| unit_hash(&c.as_os_str().to_string_lossy()).map(str::to_string))
            .collect();

        // Binaries are copied up out of `deps` without their hash. Find the hashed original, or
        // when dx linked it without one, keep every fingerprint for that binary (they're tiny).
        if hashes.is_empty() && rel.components().count() == 1 {
            match uplifted_hash(&root, path) {
                Some(hash) => hashes.push(hash),
                None => hashes.extend(bin_fingerprint_hashes(&root, path)),
            }
        }

        self.used.entry(root).or_default().extend(hashes);
    }

    fn split_root(&self, path: &Path) -> Option<(PathBuf, PathBuf)> {
        let find = |path: &Path| {
            self.roots
                .iter()
                .filter_map(|root| {
                    Some((root.clone(), path.strip_prefix(root).ok()?.to_path_buf()))
                })
                .max_by_key(|(root, _)| root.components().count())
        };

        find(path).or_else(|| find(&dunce::canonicalize(path).ok()?))
    }

    /// Save what this build used, and clean each folder if it's due. Runs on a background thread
    /// so the build isn't held up; an interrupted clean just runs again next time.
    pub(crate) fn finish(self) {
        std::thread::spawn(move || {
            let now = unix_now();
            for root in &self.roots {
                let used = self.used.get(root).cloned().unwrap_or_default();
                if let Err(err) = update_and_collect(root, &used, now, keep_days()) {
                    tracing::debug!("Skipped cleaning stale artifacts in {root:?}: {err}");
                }
            }
        });
    }
}

fn keep_days() -> u64 {
    std::env::var("DX_GC_DAYS")
        .ok()
        .and_then(|days| days.trim().parse().ok())
        .unwrap_or(DEFAULT_DAYS)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The 16-hex-digit unit hash cargo puts in names like `libfoo-0123456789abcdef.rlib`,
/// `foo-0123456789abcdef.d` or the `build/foo-0123456789abcdef` folder.
pub(crate) fn unit_hash(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    (0..bytes.len())
        .filter(|&i| bytes[i] == b'-')
        .find_map(|i| {
            let hash = name.get(i + 1..i + 17)?;
            let ends = matches!(bytes.get(i + 17), None | Some(b'.'));
            (ends
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
            .then_some(hash)
        })
}

/// Cargo hard-links `deps/foo-<hash>.exe` to `foo.exe`; the twin shares its size and mtime.
fn uplifted_hash(root: &Path, path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let stem = path.file_stem()?.to_string_lossy().replace('-', "_");
    let ext = path.extension().map(|e| e.to_string_lossy().to_string());

    fs::read_dir(root.join("deps"))
        .ok()?
        .flatten()
        .find_map(|entry| {
            let twin = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let hash = unit_hash(&name)?;
            if !name.starts_with(&format!("{stem}-"))
                || twin.extension().map(|e| e.to_string_lossy().to_string()) != ext
            {
                return None;
            }
            let twin_meta = entry.metadata().ok()?;
            (twin_meta.len() == meta.len() && twin_meta.modified().ok() == meta.modified().ok())
                .then(|| hash.to_string())
        })
}

/// Hashes of the `.fingerprint/<pkg>-<hash>` folders that track the binary `path` was built as.
fn bin_fingerprint_hashes(root: &Path, path: &Path) -> Vec<String> {
    let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
        return vec![];
    };
    read_dir(&root.join(".fingerprint"))
        .into_iter()
        .filter(|dir| dir.join(format!("bin-{stem}")).exists())
        .filter_map(|dir| {
            let name = dir.file_name()?.to_string_lossy().to_string();
            unit_hash(&name).map(str::to_string)
        })
        .collect()
}

/// `-Csave-temps` leaves the app crate's codegen units in `deps` as `app.<cgu>.rcgu.o` (and
/// `.bc`), with no unit hash. Each fat build writes a fresh set, so old ones are never read again.
fn is_save_temp(name: &str) -> bool {
    name.contains(".rcgu.") && unit_hash(name).is_none()
}

/// Merge `used` into the folder's manifest and, if a clean is due, delete what's stale.
fn update_and_collect(
    root: &Path,
    used: &HashSet<String>,
    now: u64,
    days: u64,
) -> anyhow::Result<()> {
    if !root.is_dir() {
        return Ok(());
    }

    let manifest_path = root.join(MANIFEST);
    let mut manifest: Manifest = fs::read(&manifest_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();

    for hash in used {
        manifest.used.insert(hash.clone(), now);
    }

    let cutoff = now.saturating_sub(days * DAY);
    let due = now.saturating_sub(manifest.last_gc) >= GC_INTERVAL;

    // The first time we see a folder, nothing is recorded yet, so only start the clock.
    if manifest.last_gc == 0 {
        manifest.last_gc = now;
    } else if due {
        // Don't clean while cargo (another dx, cargo, or our own exiting child) is building here.
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".cargo-lock"))?;
        let mut locked = false;
        for _ in 0..20 {
            if lock.try_lock().is_ok() {
                locked = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        anyhow::ensure!(locked, "cargo is building in this folder");

        let (count, bytes) = remove_stale(root, &manifest.used, cutoff);
        if count > 0 {
            tracing::info!(
                "Removed {count} stale build artifacts ({} MB) from {}",
                bytes / (1024 * 1024),
                root.display()
            );
        }

        manifest.used.retain(|_, last| *last >= cutoff);
        manifest.last_gc = now;
        _ = lock.unlock();
    }

    let tmp = root.join(format!("{MANIFEST}.{}", std::process::id()));
    fs::write(&tmp, serde_json::to_vec(&manifest)?)?;
    fs::rename(&tmp, &manifest_path)?;
    Ok(())
}

/// Delete unit hashes not used or rewritten since `cutoff`, plus incremental caches superseded
/// by a newer one for the same crate. Returns how many entries and bytes were removed.
fn remove_stale(root: &Path, used: &BTreeMap<String, u64>, cutoff: u64) -> (usize, u64) {
    // Fingerprints first: if we're interrupted, cargo sees missing fingerprints and rebuilds,
    // rather than trusting a fingerprint whose outputs are gone.
    let mut groups: HashMap<String, Vec<(PathBuf, u64)>> = HashMap::new();
    for sub in [".fingerprint", "build", "deps"] {
        for entry in read_dir(&root.join(sub)) {
            let name = entry
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if let Some(hash) = unit_hash(&name) {
                let mtime = newest_mtime(&entry);
                groups
                    .entry(hash.to_string())
                    .or_default()
                    .push((entry, mtime));
            }
        }
    }

    let mut doomed: Vec<PathBuf> = groups
        .into_iter()
        .filter(|(hash, entries)| {
            let recently_used = used.get(hash).is_some_and(|last| *last >= cutoff);
            let recently_built = entries.iter().any(|(_, mtime)| *mtime >= cutoff);
            !recently_used && !recently_built
        })
        .flat_map(|(_, entries)| entries.into_iter().map(|(path, _)| path))
        .collect();
    doomed.sort_by_key(|path| !path.components().any(|c| c.as_os_str() == ".fingerprint"));

    doomed.extend(read_dir(&root.join("deps")).into_iter().filter(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        is_save_temp(&name) && newest_mtime(path) < cutoff
    }));

    // Incremental caches are named by a different hash, so go by age: keep each crate's newest.
    let mut crates: HashMap<String, Vec<(PathBuf, u64)>> = HashMap::new();
    for entry in read_dir(&root.join("incremental")) {
        let name = entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if let Some((krate, _)) = name.rsplit_once('-') {
            let mtime = newest_mtime(&entry);
            crates
                .entry(krate.to_string())
                .or_default()
                .push((entry, mtime));
        }
    }
    for (_, mut dirs) in crates {
        dirs.sort_by_key(|(_, mtime)| std::cmp::Reverse(*mtime));
        doomed.extend(
            dirs.into_iter()
                .skip(1)
                .filter(|(_, mtime)| *mtime < cutoff)
                .map(|(path, _)| path),
        );
    }

    let mut count = 0;
    let mut bytes = 0;
    for path in doomed {
        let size = size_of(&path);
        let removed = match path.is_dir() {
            true => fs::remove_dir_all(&path),
            false => fs::remove_file(&path),
        };
        if removed.is_ok() {
            count += 1;
            bytes += size;
        }
    }
    (count, bytes)
}

fn read_dir(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// A file's mtime, or for a folder the newest file within two levels (cargo and rustc write
/// fingerprints, build outputs and incremental sessions there). An empty folder uses its own.
fn newest_mtime(path: &Path) -> u64 {
    let secs = |m: fs::Metadata| {
        m.modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs())
    };
    let newest_file = walkdir::WalkDir::new(path)
        .max_depth(2)
        .into_iter()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(secs)
        .max();
    newest_file.unwrap_or_else(|| fs::metadata(path).map(secs).unwrap_or(0))
}

fn size_of(path: &Path) -> u64 {
    walkdir::WalkDir::new(path)
        .into_iter()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_unit_hashes() {
        assert_eq!(
            unit_hash("libfoo-0123456789abcdef.rlib"),
            Some("0123456789abcdef")
        );
        assert_eq!(
            unit_hash("foo-bar-0123456789abcdef"),
            Some("0123456789abcdef")
        );
        assert_eq!(
            unit_hash("app-0123456789abcdef.app.1a2b-cgu.0.rcgu.o"),
            Some("0123456789abcdef")
        );
        assert_eq!(unit_hash("app.exe"), None);
        assert_eq!(unit_hash("foo-0123456789abcdeg.rlib"), None);
        assert_eq!(unit_hash("foo-0123456789abcdef0.rlib"), None);
        assert_eq!(unit_hash("g3_ui-05ysizhu9xqjp"), None);
    }

    fn touch(path: &Path, age_days: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
        let time = SystemTime::now() - Duration::from_secs(age_days * DAY);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn removes_only_stale_units() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = "aaaaaaaaaaaaaaaa";
        let used = "bbbbbbbbbbbbbbbb";
        let fresh = "cccccccccccccccc";

        for hash in [old, used, fresh] {
            let age = if hash == fresh { 0 } else { 30 };
            touch(&root.join(format!("deps/libfoo-{hash}.rlib")), age);
            touch(&root.join(format!(".fingerprint/foo-{hash}/lib-foo")), age);
        }
        touch(&root.join("incremental/foo-old/s-1/x"), 30);
        touch(&root.join("incremental/foo-new/s-1/x"), 0);
        touch(&root.join("incremental/bar-only/s-1/x"), 30);
        touch(&root.join("deps/app.abc123.0god3ts.rcgu.o"), 30);
        touch(&root.join("deps/app.def456.0a6vnkd.rcgu.o"), 0);
        touch(&root.join("deps/app.exe"), 30);

        let now = unix_now();
        let used_map = BTreeMap::from([(used.to_string(), now)]);
        remove_stale(root, &used_map, now - 7 * DAY);

        assert!(root.join(format!("deps/libfoo-{used}.rlib")).exists());
        assert!(root.join(format!("deps/libfoo-{fresh}.rlib")).exists());
        assert!(root.join("incremental/foo-new").exists());
        assert!(
            root.join("incremental/bar-only").exists(),
            "keeps a crate's newest cache"
        );
        assert!(!root.join(format!("deps/libfoo-{old}.rlib")).exists());
        assert!(!root.join(format!(".fingerprint/foo-{old}")).exists());
        assert!(!root.join("incremental/foo-old").exists());
        assert!(!root.join("deps/app.abc123.0god3ts.rcgu.o").exists());
        assert!(root.join("deps/app.def456.0a6vnkd.rcgu.o").exists());
        assert!(
            root.join("deps/app.exe").exists(),
            "never touches unhashed outputs"
        );
    }

    #[test]
    fn records_unhashed_binary_by_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        touch(&root.join("app.exe"), 0);
        touch(&root.join(".fingerprint/app-aaaaaaaaaaaaaaaa/bin-app"), 0);
        touch(&root.join(".fingerprint/lib-bbbbbbbbbbbbbbbb/lib-lib"), 0);

        let mut usage = UsageRecorder {
            roots: vec![root.clone()],
            used: HashMap::new(),
        };
        usage.record_path(&root.join("app.exe"));
        assert_eq!(
            usage.used[&root],
            HashSet::from(["aaaaaaaaaaaaaaaa".to_string()])
        );
    }
}
