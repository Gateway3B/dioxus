use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Hosted mode (`--hosted`): the app's web build in the platform's WebView, beside a native host.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub(crate) struct HostedConfig {
    /// Over-the-air pages: the host takes newer web builds without a new app.
    #[serde(default)]
    pub(crate) page_updates: Option<PageUpdatesConfig>,
}

/// Where a host looks for pages, built into the host so they work with no app code.
///
/// ```toml
/// [hosted.page_updates]
/// endpoint = "https://updates.example.com/{{target}}/pages.json"
/// pubkey = "RWQ..."
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub(crate) struct PageUpdatesConfig {
    /// The manifest URL. May contain `{{target}}`, `{{arch}}` and `{{current_version}}`.
    pub(crate) endpoint: String,

    /// The minisign public key pages are signed with.
    pub(crate) pubkey: String,

    /// Take `pages["<target>-<variant>"]` rather than `pages["<target>"]`, for a build made for
    /// one distribution (a store).
    #[serde(default)]
    pub(crate) variant: Option<String>,
}
