use dx_wire_format::StructuredBuildArtifacts;

use crate::{
    Anonymized, AppBuilder, BuildArtifacts, BuildId, BuildMode, BuildRequest, BundleFormat,
    Platform, TargetArgs, Workspace, cli::*,
};

/// Build the Rust Dioxus app and all of its assets.
///
/// Produces a final output build. If a "server" feature is present in the package's Cargo.toml, it will
/// be considered a fullstack app and the server will be built as well.
#[derive(Clone, Debug, Default, Parser)]
pub struct BuildArgs {
    /// Enable fullstack mode [default: false]
    ///
    /// This is automatically detected from `dx serve` if the "fullstack" feature is enabled by default.
    #[arg(
        long,
        default_missing_value = "true",
        num_args = 0..=1,
    )]
    pub(crate) fullstack: Option<bool>,

    /// Pre-render all routes returned from the app's `/static_routes` endpoint [default: false]
    #[clap(long)]
    pub(crate) ssg: bool,

    /// Force a "fat" binary, required to use `dx build-tools hotpatch`
    #[clap(long)]
    pub(crate) fat_binary: bool,

    /// This flag only applies to fullstack builds. By default fullstack builds will run the server
    /// and client builds in parallel. This flag will force the client build to finish before the server build starts. [default: false]
    ///
    /// If CI is enabled, this will be set to true by default.
    ///
    #[clap(
        long, default_missing_value = "true",
        num_args = 0..=1,
    )]
    pub(crate) force_sequential: Option<bool>,

    /// Hosted mode (G3-WASM-WEBVIEW.md): the app's web build runs inside the WebView of a native
    /// host, on Android, iOS, Windows, macOS or Linux. Builds the web client with the app's
    /// `hosted-page` feature, bundles it as `www/`, and builds the app with `hosted-host`.
    /// Under `dx serve`, the page is served like a web app instead (hot reload) and the host
    /// loads it from the devserver. [default: false]
    #[clap(long)]
    pub(crate) hosted: bool,

    /// Arguments for the build itself
    #[clap(flatten)]
    pub(crate) build_arguments: TargetArgs,
}

impl BuildArgs {
    pub(crate) fn force_sequential_build(&self) -> bool {
        self.force_sequential
            .unwrap_or_else(|| std::env::var("CI").is_ok())
    }
}

fn should_build_sequentially(force_sequential: bool, ssg: bool) -> bool {
    // SSG renders into the client output, so the client must refresh index.html before the server
    // reads it as the render template. Otherwise repeated builds can render into stale SSG output.
    force_sequential || ssg
}

impl Anonymized for BuildArgs {
    fn anonymized(&self) -> Value {
        json! {{
            "fullstack": self.fullstack,
            "ssg": self.ssg,
            "build_arguments": self.build_arguments.anonymized(),
        }}
    }
}

pub struct BuildTargets {
    pub client: BuildRequest,
    pub server: Option<BuildRequest>,
    /// A hosted build's page, the web build the client bundles. Built before the client.
    pub page: Option<BuildRequest>,
}

impl CommandWithPlatformOverrides<BuildArgs> {
    /// We need to decompose the combined `BuildArgs` into the individual targets that we need to build.
    ///
    /// Only in a few cases do we spin out an additional server binary:
    /// - the fullstack feature is passed
    /// - the fullstack flag is enabled
    /// - the server flag is enabled
    ///
    /// The buildtargets configuration comes in two flavors:
    /// - implied via the `fullstack` feature
    /// - explicit when using `@server and @client`
    ///
    /// We use the client arguments to build the client target, and then make a few changes to make
    /// the server target.
    ///
    /// The `--fullstack` feature is basically the same as passing `--features fullstack`
    ///
    /// Some examples:
    /// ```shell, ignore
    /// dx serve --target wasm32-unknown-unknown --fullstack            # serves both client and server
    /// dx serve --target wasm32-unknown-unknown --features fullstack   # serves both client and server
    /// dx serve --target wasm32-unknown-unknown                        # only serves the client
    /// dx serve --target wasm32-unknown-unknown                        # servers both if `fullstack` is enabled on dioxus
    /// dx serve @client --target wasm32-unknown-unknown                # only serves the client
    /// dx serve @client --target wasm32-unknown-unknown --fullstack    # serves both client and server
    /// ```
    ///
    /// Currently it is not possible to serve the server without the client, but this could be added in the future.
    pub async fn into_targets(mut self) -> Result<BuildTargets> {
        let workspace = Workspace::current().await?;

        // do some logging to ensure dx matches the dioxus version since we're not always API compatible
        workspace.check_dioxus_version_against_cli();

        // The client args are the `@client` arguments, or the shared build arguments if @client is not specified.
        let client_args = &self.client.as_ref().unwrap_or(&self.shared).build_arguments;

        // Create the client build request
        let hosted = self.shared.hosted;
        let mut client = if hosted {
            let mut host_args = client_args.clone();
            host_args.features.push("hosted-host".into());
            BuildRequest::new(&host_args, workspace.clone()).await?
        } else {
            BuildRequest::new(client_args, workspace.clone()).await?
        };

        // A hosted app's page: the same app built for the web, which the client bundles.
        let page = match hosted {
            false => None,
            true => {
                if matches!(client.bundle, BundleFormat::Web | BundleFormat::Server) {
                    anyhow::bail!(
                        "--hosted builds a native app around the web build: pass --android, --ios, \
                         --windows, --macos or --linux"
                    );
                }
                let mut page_args = client_args.clone();
                page_args.platform = crate::Platform::Web;
                page_args.renderer = None;
                page_args.bundle = None;
                page_args.target = None;
                page_args.device = None;
                page_args.features.push("hosted-page".into());
                let mut page = BuildRequest::new(&page_args, workspace.clone()).await?;
                page.is_hosted_page = true;
                client.hosted_page = Some(page.root_dir());
                Some(page)
            }
        };

        // Create the server build request if needed
        let mut server = None;
        // `--fullstack false` wins over the `fullstack` feature: a phone build
        // of a fullstack app ships no server, and building one costs minutes.
        // A hosted app talks to a server that is already running; it ships none.
        let fullstack = !hosted
            && self
                .shared
                .fullstack
                .unwrap_or_else(|| client.fullstack_feature_enabled());
        if fullstack || self.server.is_some() {
            match self.server.as_mut() {
                Some(server_args) => {
                    // Make sure we set the client target here so @server knows to place its output into the @client target directory.
                    server_args.build_arguments.client_target = Some(client.main_target.clone());

                    // We don't override anything except the bundle format since @server usually implies a server output
                    server_args.build_arguments.bundle = server_args
                        .build_arguments
                        .bundle
                        .or(Some(BundleFormat::Server));

                    server = Some(
                        BuildRequest::new(&server_args.build_arguments, workspace.clone()).await?,
                    );
                }
                None if client_args.platform == Platform::Server => {
                    // If the user requests a server build with `--server`, then we don't need to build a separate server binary.
                    // There's no client to use, so even though fullstack is true, we only build the server.
                }
                None => {
                    let mut args = self.shared.build_arguments.clone();
                    args.platform = crate::Platform::Server;
                    args.renderer = Some(crate::Renderer::Server);
                    args.bundle = Some(crate::BundleFormat::Server);
                    args.target = Some(target_lexicon::Triple::host());
                    server = Some(BuildRequest::new(&args, workspace.clone()).await?);
                }
            }
        }

        Ok(BuildTargets {
            client,
            server,
            page,
        })
    }

    pub async fn build(self) -> Result<StructuredOutput> {
        tracing::info!("Building project...");

        let ssg = self.shared.ssg;
        let force_sequential = should_build_sequentially(self.shared.force_sequential_build(), ssg);
        let mode = match self.shared.fat_binary {
            true => BuildMode::Fat,
            false => BuildMode::Base,
        };
        let targets = self.into_targets().await?;

        // The client bundles the page's output, so the page is built first.
        if let Some(page) = &targets.page {
            Self::build_client_inner(page, BuildMode::Base).await?;
        }

        let build_client = Self::build_client_inner(&targets.client, mode.clone());
        let build_server = Self::build_server_inner(&targets.server, mode.clone(), ssg);

        let (client, server) = match force_sequential {
            true => (build_client.await, build_server.await),
            false => tokio::join!(build_client, build_server),
        };

        Ok(StructuredOutput::BuildsFinished {
            client: client?.into_structured_output(),
            server: server?.map(|s| s.into_structured_output()),
        })
    }

    pub(crate) async fn build_client_inner(
        request: &BuildRequest,
        mode: BuildMode,
    ) -> Result<BuildArtifacts> {
        AppBuilder::started(request, mode, BuildId::PRIMARY)?
            .finish_build()
            .await
            .inspect(|_| {
                tracing::info!(path = ?request.root_dir(), "Client build completed successfully! 🚀");
            })
    }

    pub(crate) async fn build_server_inner(
        request: &Option<BuildRequest>,
        mode: BuildMode,
        ssg: bool,
    ) -> Result<Option<BuildArtifacts>> {
        let Some(server) = request.as_ref() else {
            return Ok(None);
        };

        // If the server is present, we need to build it as well
        let mut server_build = AppBuilder::started(server, mode, BuildId::SECONDARY)?;
        let server_artifacts = server_build.finish_build().await?;

        // Run SSG and cache static routes
        if ssg {
            server_build.pre_render_static_routes(None, None).await?;
        }

        tracing::info!(path = ?server.root_dir(), "Server build completed successfully! 🚀");

        Ok(Some(server_artifacts))
    }
}

impl BuildArtifacts {
    pub(crate) fn into_structured_output(self) -> StructuredBuildArtifacts {
        // Extract the tip crate's args for the structured output.
        // The tip crate is identified by replacing hyphens with underscores in the target name,
        // but since we don't have the BuildRequest here, we look for the entry with link_args
        // (only the tip crate has link_args attached) or fall back to any entry.
        let (rustc_args, rustc_envs, rustc_cwd) = self
            .workspace_rustc
            .rustc_args
            .iter()
            .find(|(k, _v)| k.ends_with(".bin"))
            .map(|f| (f.1.args.clone(), f.1.envs.clone(), f.1.cwd.clone()))
            .unwrap_or_default();

        StructuredBuildArtifacts {
            path: self.root_dir,
            exe: self.exe,
            rustc_args,
            rustc_envs,
            cwd: rustc_cwd,
            link_args: self.workspace_rustc.link_args,
            assets: self.assets.unique_assets().cloned().collect(),
        }
    }
}
