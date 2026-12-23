//! Looking for over-the-air pages: ask an update endpoint for a newer page for this host,
//! download it, check its minisign signature, and hand it to [`pages::install`](crate::pages).
//!
//! A manifest lists one page per platform under `pages`:
//!
//! ```json
//! { "pages": { "android": { "version": "1.2.1", "abi": 1, "host_min": "1.2.0",
//!                           "url": "https://…/page.zip", "signature": "…" } } }
//! ```
//!
//! Anything else in the file is ignored, so the same file can be an app updater's release feed.
//! A page is taken only when it was built for this host's [`ABI`](crate::pages::ABI), this app
//! version meets its `host_min`, it is newer than both the app (whose bundle has its own page)
//! and the installed page, and it was not rejected before. Nothing asks the user: the page is
//! the app's content, as a deploy is on the web.

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::Path,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use dioxus_fullstack::reqwest;
use serde::Deserialize;

use crate::pages;

/// Where a host looks for pages and how it tells a genuine one.
///
/// ```rust,ignore
/// dioxus::hosted::pages::configure(
///     PageUpdates::new("https://updates.example.com/pages.json", PUBLIC_KEY, env!("CARGO_PKG_VERSION")),
/// )?;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageUpdates {
    endpoints: Vec<String>,
    pubkey: String,
    app_version: String,
    variant: Option<String>,
    headers: Vec<(String, String)>,
    timeout: Duration,
}

impl PageUpdates {
    /// `endpoint` answers with the manifest, or 204 for nothing new. It may contain
    /// `{{target}}` (`android`, `ios`, `windows`, `darwin`, `linux`), `{{arch}}` (`aarch64`,
    /// `x86_64`, `armv7`, `i686`) and `{{current_version}}`, filled in before the request: the
    /// placeholders Tauri's updater uses. `pubkey` is the minisign public key pages are signed
    /// with (a `minisign.pub` file, its key line, or the base64 form `tauri signer generate`
    /// prints). `app_version` is the installed app's semver version, usually
    /// `env!("CARGO_PKG_VERSION")`.
    pub fn new(
        endpoint: impl Into<String>,
        pubkey: impl Into<String>,
        app_version: impl Into<String>,
    ) -> Self {
        Self {
            endpoints: vec![endpoint.into()],
            pubkey: pubkey.into(),
            app_version: app_version.into(),
            variant: None,
            headers: Vec::new(),
            timeout: Duration::from_secs(30),
        }
    }

    /// Another endpoint, asked when the ones before it fail.
    pub fn endpoint(mut self, url: impl Into<String>) -> Self {
        self.endpoints.push(url.into());
        self
    }

    /// Take `pages["<target>-<variant>"]` instead of `pages["<target>"]`. A page is built for
    /// one distribution (its backend, its store's policies), so a store build names its store.
    pub fn variant(mut self, variant: impl Into<String>) -> Self {
        self.variant = Some(variant.into());
        self
    }

    /// A header sent with every request, for an endpoint that wants a token or a channel.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// How long a request may take; 30 seconds unless set.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The manifest entry this host takes.
    fn page_key(&self) -> String {
        match &self.variant {
            Some(variant) => format!("{}-{variant}", target()),
            None => target().to_string(),
        }
    }
}

static CONFIG: Mutex<Option<PageUpdates>> = Mutex::new(None);

/// The host's runtime, once it runs: checks are spawned on it.
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// Turn on page updates, or replace their settings, and look for a page: now if the host is
/// running, else once it starts. Refuses a key or version that could never work.
pub fn configure(updates: PageUpdates) -> Result<(), String> {
    public_key(&updates.pubkey)?;
    semver::Version::parse(updates.app_version.trim_start_matches('v'))
        .map_err(|e| format!("The app version {} is not semver: {e}", updates.app_version))?;
    if updates.endpoints.is_empty() {
        return Err("Page updates need an endpoint".into());
    }
    *CONFIG.lock().unwrap_or_else(|e| e.into_inner()) = Some(updates);
    check();
    Ok(())
}

/// Look for a newer page in the background, such as when the user checks for updates. A page
/// it installs is served from the next launch. Does nothing before [`configure`], or in a
/// build that never takes pages (`dx serve`, a debug page from `DIOXUS_HOSTED_WWW`).
pub fn check() {
    let Some(runtime) = RUNTIME.get() else {
        return;
    };
    if config().is_none() || !pages::supported() {
        return;
    }
    runtime.spawn(async {
        match check_now().await {
            Ok(Some(version)) => {
                tracing::info!("dioxus-hosted: page {version} installed for the next launch")
            }
            Ok(None) => {}
            Err(error) => tracing::warn!("dioxus-hosted: page update failed: {error}"),
        }
    });
}

/// Look for a newer page and install it. Returns the version installed for the next launch.
pub async fn check_now() -> Result<Option<String>, String> {
    // A launch-time check and a user's can overlap; two installs must not.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE_AT_A_TIME.lock().await;
    let (Some(config), Some(root)) = (config(), pages::root()) else {
        return Ok(None);
    };
    if !pages::supported() {
        return Ok(None);
    }
    // Fullstack's client trusts roots built into the app. A plain `reqwest::Client` asks Android's
    // certificate verifier, which panics on the first HTTPS request unless JNI was set up for it.
    let client = dioxus_fullstack::ClientRequest::new_reqwest_client();
    let Some(manifest) = manifest(&client, &config).await? else {
        return Ok(None);
    };
    let Some(page) = choose(
        &manifest,
        &config.page_key(),
        &config.app_version,
        pages::ABI,
        pages::installed().as_deref(),
        &pages::rejected(),
    )?
    else {
        return Ok(None);
    };

    let directory = root.join(".download");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).map_err(|e| format!("Could not make {directory:?}: {e}"))?;
    let archive = directory.join("page.zip");
    let result = match download(&client, &config, &page.url, &archive).await {
        Ok(()) => {
            let pubkey = config.pubkey.clone();
            let (version, signature) = (page.version.clone(), page.signature);
            let archive = archive.clone();
            tokio::task::spawn_blocking(move || {
                verify_file(&pubkey, &signature, &archive)?;
                pages::install(&version, &archive)
            })
            .await
            .map_err(|e| format!("The page install stopped: {e}"))?
        }
        Err(error) => Err(error),
    };
    let _ = fs::remove_dir_all(&directory);
    result.map(|()| Some(page.version))
}

/// Page updates as `[hosted.page_updates]` in `Dioxus.toml` set them, which dx builds into a
/// host, or `None` when it has none.
fn from_build() -> Option<PageUpdates> {
    let endpoint = option_env!("DIOXUS_HOSTED_PAGES_ENDPOINT")?;
    let pubkey = option_env!("DIOXUS_HOSTED_PAGES_PUBKEY")?;
    let version = option_env!("DIOXUS_HOSTED_APP_VERSION")?;
    let updates = PageUpdates::new(endpoint, pubkey, version);
    Some(match option_env!("DIOXUS_HOSTED_PAGES_VARIANT") {
        Some(variant) => updates.variant(variant),
        None => updates,
    })
}

/// At launch: the app's own settings if it gave any (`HostConfig::with_page_updates`, or
/// [`configure`] before launch), else `Dioxus.toml`'s.
pub(crate) fn configure_at_launch(from_app: Option<PageUpdates>) {
    let updates = match from_app {
        Some(updates) => updates,
        None if config().is_some() => return,
        None => match from_build() {
            Some(updates) => updates,
            None => return,
        },
    };
    if let Err(error) = configure(updates) {
        tracing::error!("dioxus-hosted: page updates are misconfigured: {error}");
    }
}

/// The host's runtime is up: remember it, and look for a page if page updates are on.
pub(crate) fn started(runtime: tokio::runtime::Handle) {
    let _ = RUNTIME.set(runtime);
    check();
}

fn config() -> Option<PageUpdates> {
    CONFIG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn request(client: &reqwest::Client, config: &PageUpdates, url: &str) -> reqwest::RequestBuilder {
    config.headers.iter().fold(
        client.get(url).timeout(config.timeout),
        |request, (name, value)| request.header(name, value),
    )
}

/// The first endpoint's manifest, or `None` for a 204. An endpoint that fails moves on to the
/// next; only when every one fails is the check a failure.
async fn manifest(
    client: &reqwest::Client,
    config: &PageUpdates,
) -> Result<Option<Vec<u8>>, String> {
    let mut last_error = String::new();
    for endpoint in &config.endpoints {
        let url = fill_placeholders(endpoint, &config.app_version);
        let response = match request(client, config, &url).send().await {
            Ok(response) => response,
            Err(error) => {
                last_error = format!("{url}: {error}");
                continue;
            }
        };
        match response.status().as_u16() {
            204 => return Ok(None),
            200 => {
                return response
                    .bytes()
                    .await
                    .map(|body| Some(body.to_vec()))
                    .map_err(|e| format!("{url}: {e}"));
            }
            status => last_error = format!("{url} answered HTTP {status}"),
        }
    }
    Err(format!(
        "No page endpoint answered. Last error: {last_error}"
    ))
}

async fn download(
    client: &reqwest::Client,
    config: &PageUpdates,
    url: &str,
    to: &Path,
) -> Result<(), String> {
    let mut response = request(client, config, url)
        .send()
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "Downloading the page answered HTTP {}",
            response.status()
        ));
    }
    let mut file = fs::File::create(to).map_err(|e| format!("Could not save the page: {e}"))?;
    while let Some(chunk) = response.chunk().await.map_err(|e| format!("{url}: {e}"))? {
        file.write_all(&chunk)
            .map_err(|e| format!("Could not save the page: {e}"))?;
    }
    Ok(())
}

/// One page in a manifest: a web build alone, for one platform's host.
#[derive(Debug, Clone, Deserialize)]
struct PageEntry {
    version: String,
    /// The page-host protocol it was built for ([`pages::ABI`]).
    abi: u32,
    /// The oldest app version whose host runs this page. Without one the page is for no host
    /// but its own build's, which already bundles it.
    #[serde(default)]
    host_min: Option<String>,
    url: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    #[serde(default)]
    pages: BTreeMap<String, PageEntry>,
}

/// A page on offer to this host.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Offer {
    version: String,
    url: String,
    signature: String,
}

/// The page in `manifest` this host should install, if any: the one under `key`, built for
/// `abi`, whose `host_min` the app (`app_version`) meets, newer than the app's bundled page and
/// than `installed`, and not `rejected` before.
fn choose(
    manifest: &[u8],
    key: &str,
    app_version: &str,
    abi: u32,
    installed: Option<&str>,
    rejected: &[String],
) -> Result<Option<Offer>, String> {
    let manifest: Manifest = serde_json::from_slice(manifest)
        .map_err(|e| format!("The page manifest is not valid: {e}"))?;
    let Some(page) = manifest.pages.get(key) else {
        return Ok(None);
    };
    let version = page.version.trim_start_matches('v');
    let fits = page.abi == abi
        && page
            .host_min
            .as_deref()
            .is_some_and(|min| !is_newer(min, app_version))
        && is_newer(version, app_version)
        && installed.is_none_or(|installed| is_newer(version, installed))
        && !rejected.iter().any(|rejected| rejected == version)
        && !page.signature.trim().is_empty();
    Ok(fits.then(|| Offer {
        version: version.to_string(),
        url: page.url.clone(),
        signature: page.signature.clone(),
    }))
}

/// `true` when `candidate` is a strictly newer semantic version. One that does not parse is
/// never newer, so garbage cannot win. A leading `v` is allowed.
fn is_newer(candidate: &str, current: &str) -> bool {
    match (
        semver::Version::parse(candidate.trim_start_matches('v')),
        semver::Version::parse(current.trim_start_matches('v')),
    ) {
        (Ok(candidate), Ok(current)) => candidate > current,
        _ => false,
    }
}

/// Tauri's name for this OS.
fn target() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}

/// Tauri's name for this architecture.
fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86" => "i686",
        "arm" => "armv7",
        arch => arch,
    }
}

fn fill_placeholders(endpoint: &str, app_version: &str) -> String {
    endpoint
        .replace("{{current_version}}", app_version)
        .replace("{{target}}", target())
        .replace("{{arch}}", arch())
}

fn public_key(text: &str) -> Result<minisign_verify::PublicKey, String> {
    let text = text.trim();
    let invalid = |e: minisign_verify::Error| format!("The page public key is invalid: {e}");
    if text.starts_with("untrusted comment:") {
        return minisign_verify::PublicKey::decode(text).map_err(invalid);
    }
    if let Ok(key) = minisign_verify::PublicKey::from_base64(text) {
        return Ok(key);
    }
    // `tauri signer generate` prints the whole key file, base64 again.
    let unwrapped = base64_text(text).ok_or("The page public key is not base64")?;
    minisign_verify::PublicKey::decode(unwrapped.trim()).map_err(invalid)
}

fn signature(text: &str) -> Result<minisign_verify::Signature, String> {
    let text = text.trim();
    let text = if text.starts_with("untrusted comment:") {
        text.to_string()
    } else {
        // What `tauri signer sign` writes: the .sig file, base64 again.
        base64_text(text).ok_or("The page signature is not base64")?
    };
    minisign_verify::Signature::decode(text.trim())
        .map_err(|e| format!("The page signature is malformed: {e}"))
}

/// Check a downloaded page against its signature, read in pieces for a prehashed signature
/// (what `minisign -S` and current Tauri signers write). A legacy one is over the raw bytes.
fn verify_file(pubkey: &str, signature_text: &str, path: &Path) -> Result<(), String> {
    let key = public_key(pubkey)?;
    let signature = signature(signature_text)?;
    let failed = |e: minisign_verify::Error| format!("The page failed signature verification: {e}");
    match key.verify_stream(&signature) {
        Ok(mut stream) => {
            let mut file =
                fs::File::open(path).map_err(|e| format!("Could not open the page: {e}"))?;
            let mut buffer = vec![0u8; 256 * 1024];
            loop {
                let read = file
                    .read(&mut buffer)
                    .map_err(|e| format!("Could not read the page: {e}"))?;
                if read == 0 {
                    break;
                }
                stream.update(&buffer[..read]);
            }
            stream.finalize().map_err(failed)
        }
        Err(minisign_verify::Error::UnsupportedLegacyMode) => {
            let bytes = fs::read(path).map_err(|e| format!("Could not read the page: {e}"))?;
            key.verify(&bytes, &signature, true).map_err(failed)
        }
        Err(error) => Err(failed(error)),
    }
}

fn base64_text(text: &str) -> Option<String> {
    String::from_utf8(base64_decode(text)?).ok()
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A throwaway key with a fixed seed, and a file signed with it as `minisign -S` signs
    // (prehashed) and as an older `tauri signer sign` does (legacy, wrapped in base64).
    const PUBLIC_KEY: &str = "untrusted comment: minisign public key EFCDAB8967452301\nRWQBI0VniavN7wOhB7/zzhC+HXDdGOdLwJln5NYwm6UNXx3chmQSVTG4\n";
    const PUBLIC_KEY_LINE: &str = "RWQBI0VniavN7wOhB7/zzhC+HXDdGOdLwJln5NYwm6UNXx3chmQSVTG4";
    const TAURI_PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXkgRUZDREFCODk2NzQ1MjMwMQpSV1FCSTBWbmlhdk43d09oQjcvenpoQytIWERkR09kTHdKbG41Tll3bTZVTlh4M2NobVFTVlRHNAo=";
    const SIGNED: &str = r#"{"version":"1.1.0","runtime_version":"1.0.0","files":[{"path":"index.html","sha256":"ff2eca2f6c4b9b6970340e8aa384379e0cdc6fa5b69d8589614bc8b283207118","size":13},{"path":"css/app.css","sha256":"8dfb68c5781865682600b50d23b899aad50266d3ae120933504e64cda5781e3d","size":21}]}"#;
    const SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRUQBI0VniavN77NjGcAtGJUWAMcvC2YTJWkqVhRpaKj3tHJ7QLmZPG8SNC5LspXfHJMeGC1PWY/kmL7mLK4NSFX6TvX86YWCiAo=\ntrusted comment: timestamp:0\tfile:manifest.json\n2Y6s2X5LNlxoRHKxEpkyGDOKgypzYKhIa3YB279Uz5wkV4F6MD14jvw2zn2WeAZ3HPR3DN7w9VpTfhBt7O/pCQ==\n";
    const TAURI_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG1pbmlzaWduIHNlY3JldCBrZXkKUldRQkkwVm5pYXZON3pSZmZWcGpoZmViNlRaM1ZSQ0c1REIzNXBNUUZhU3hXNkVWeXBvdGQ2UTJzaVlvNGE4Y2tJYVFaSDJvUlB0dm5RcllPd1g5SHNCR0Iwa09tU2UwK2dFPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDowCWZpbGU6bWFuaWZlc3QuanNvbgpOa3pubVVRWUZDSmdwc1ZlWm9HVG5OY1dFeW5DUVNmSVBGRHFxS0lqMnVkY0paVkY1VGc3Mkt2dTlIRy9SNWZhdlJGUnRXNXA4dXhEMXJRMjBxcGhDdz09Cg==";

    fn manifest(pages: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "version": "0.1.15", "platforms": {}, "pages": pages,
        }))
        .unwrap()
    }

    fn page(version: &str, abi: u32, host_min: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "version": version, "abi": abi, "host_min": host_min,
            "url": "https://example.com/page.zip", "signature": SIGNATURE,
        })
    }

    fn offered(
        manifest: &[u8],
        key: &str,
        app: &str,
        installed: Option<&str>,
        rejected: &[String],
    ) -> Option<String> {
        choose(manifest, key, app, 1, installed, rejected)
            .unwrap()
            .map(|offer| offer.version)
    }

    #[test]
    fn a_page_goes_only_to_the_hosts_it_was_made_for() {
        let good = manifest(serde_json::json!({ "android": page("0.1.16", 1, Some("0.1.15")) }));
        assert_eq!(
            offered(&good, "android", "0.1.15", None, &[]).as_deref(),
            Some("0.1.16")
        );
        // Hosts older than host_min, newer than the page, or at it already.
        assert_eq!(offered(&good, "android", "0.1.14", None, &[]), None);
        assert_eq!(offered(&good, "android", "0.1.16", None, &[]), None);
        assert_eq!(
            offered(&good, "android", "0.1.15", Some("0.1.16"), &[]),
            None
        );
        assert_eq!(
            offered(&good, "android", "0.1.15", Some("0.1.15"), &[]).as_deref(),
            Some("0.1.16")
        );
        assert_eq!(
            offered(&good, "android", "0.1.15", None, &["0.1.16".into()]),
            None
        );
        // Another protocol, no host_min, another platform.
        let other_abi =
            manifest(serde_json::json!({ "android": page("0.1.16", 2, Some("0.1.15")) }));
        assert_eq!(offered(&other_abi, "android", "0.1.15", None, &[]), None);
        let no_min = manifest(serde_json::json!({ "android": page("0.1.16", 1, None) }));
        assert_eq!(offered(&no_min, "android", "0.1.15", None, &[]), None);
        assert_eq!(offered(&good, "windows", "0.1.15", None, &[]), None);
        // A variant is its own entry: a store build never takes the direct build's page.
        let store = manifest(
            serde_json::json!({ "android-google_play": page("0.1.16", 1, Some("0.1.15")) }),
        );
        assert_eq!(offered(&store, "android", "0.1.15", None, &[]), None);
        assert_eq!(
            offered(&store, "android-google_play", "0.1.15", None, &[]).as_deref(),
            Some("0.1.16")
        );
        assert_eq!(
            offered(&good, "android-google_play", "0.1.15", None, &[]),
            None
        );
        // A feed with no pages at all, and one that is not JSON.
        assert_eq!(
            offered(br#"{"version":"0.1.15"}"#, "android", "0.1.15", None, &[]),
            None
        );
        assert!(choose(b"<html>", "android", "0.1.15", 1, None, &[]).is_err());
    }

    #[test]
    fn keys_and_signatures_are_accepted_in_every_form_minisign_and_tauri_write() {
        let directory =
            std::env::temp_dir().join(format!("dioxus-hosted-sig-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("page.zip");
        fs::write(&path, SIGNED).unwrap();
        for key in [PUBLIC_KEY, PUBLIC_KEY_LINE, TAURI_PUBLIC_KEY] {
            verify_file(key, SIGNATURE, &path).unwrap();
            verify_file(key, TAURI_SIGNATURE, &path).unwrap();
        }
        fs::write(&path, SIGNED.replace("1.1.0", "1.1.1")).unwrap();
        let error = verify_file(PUBLIC_KEY, SIGNATURE, &path).unwrap_err();
        assert!(error.contains("signature verification"), "{error}");
        assert!(verify_file(PUBLIC_KEY, TAURI_SIGNATURE, &path).is_err());
        assert!(public_key("not a key").is_err());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn configure_refuses_what_could_never_work() {
        let bad_key = PageUpdates::new("https://u.test/pages.json", "not a key", "1.0.0");
        assert!(configure(bad_key).is_err());
        let bad_version = PageUpdates::new("https://u.test/pages.json", PUBLIC_KEY, "soon");
        assert!(configure(bad_version).is_err());
    }

    #[test]
    fn endpoints_fill_the_same_placeholders_as_tauri() {
        let url = fill_placeholders(
            "https://u.test/{{target}}-{{arch}}/{{current_version}}",
            "1.2.0",
        );
        assert_eq!(url, format!("https://u.test/{}-{}/1.2.0", target(), arch()));
        let updates = PageUpdates::new("https://u.test", PUBLIC_KEY, "1.0.0").variant("app_store");
        assert_eq!(updates.page_key(), format!("{}-app_store", target()));
    }

    #[test]
    fn versions_compare_as_semver() {
        assert!(is_newer("1.10.0", "1.9.0"));
        assert!(is_newer("v1.0.0", "1.0.0-beta.2"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("garbage", "1.0.0"));
    }
}
