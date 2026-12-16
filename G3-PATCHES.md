# G3 patches

This fork's `main` is upstream `DioxusLabs/dioxus` `main` plus the commits
below, oldest first. Each upstream PR is one squashed commit titled
`g3: <what> (DioxusLabs/dioxus#NNNN)`; our own patches use the same `g3:`
prefix without a PR number. Review this file on every rebase.

Base: upstream `main` at `d1d883956` (2026-11-27), the `v0.8.0-alpha.4`
release. Upstream status checked 2026-11-27: every PR below is open with no
maintainer review, except #5812, which its author closed unmerged on
2026-11-24 with no replacement. Each needs our own testing (on a device for the
mobile ones).

Upstream moved `packages/cli` to `packages/dx` (#6055): conflict notes below
that name `cli/src/...` now mean `dx/src/...`.

## Store release

| PR | What | Why we carry it | Upstream | Conflict notes |
| --- | --- | --- | --- | --- |
| [#5735](https://github.com/DioxusLabs/dioxus/pull/5735) | Configurable Android `versionCode` and Apple `CFBundleVersion` | `versionCode` was hard-coded to 1, so Play rejects every upload after the first; CI stamps a build number | open | clean |
| [#5591](https://github.com/DioxusLabs/dioxus/pull/5591) | App Store-ready iOS bundles (`--appstore`, DT* metadata, Info.plist defaults, profile choice) | `dx bundle --ios` produced an `.ipa` Apple's validator rejects | open | `build/request.rs`: kept #5735's fields and `appstore` |
| [#5864](https://github.com/DioxusLabs/dioxus/pull/5864) | Sign bundled frameworks before the app | Unsigned Swift plugin frameworks (g3-native-plugins) fail device installs | open | `build/apple.rs`: both add a `tests` module; this PR's is `framework_signing_tests` |
| [#5901](https://github.com/DioxusLabs/dioxus/pull/5901) | iOS app icon from `[ios] icon` / `[bundle] icon` via actool | iOS apps had no icon; App Store upload fails its icon check | open | clean; actool deployment target uses #5591's `DEFAULT_IOS_DEPLOYMENT_TARGET` |
| [#5693](https://github.com/DioxusLabs/dioxus/pull/5693) | Android launcher icons from `[bundle] icon` | Android apps always shipped the Dioxus icon | open | The branch also carries an older copy of #5591 and a framework-signing commit #5864 replaces: dropped. Kept its Swift-framework deployment-target pinning (ITMS-90208). `Cargo.lock` re-resolved for `resvg`/`xml-rs` |
| [#5906](https://github.com/DioxusLabs/dioxus/pull/5906) | Android template to AGP 9.4, compile SDK 37, target SDK 36 | Play's target-API rule; AGP 8 is outdated | open | clean |
| [#5972](https://github.com/DioxusLabs/dioxus/pull/5972) | Package only the built ABI in APKs | Stale or plugin-prebuilt ABIs ended up in the APK | open | clean |
| [#5861](https://github.com/DioxusLabs/dioxus/pull/5861) | Apply `[android]` manifest, resources and raw application keys | They were parsed but never applied | open | Ported the PR's module-level `AndroidHandlebarsObjects::new` onto the fields #5735/#5906/#5972 added (`version_code`, `compile_sdk_minor`, `build_tools_version`, `abi`); manifest keeps main's `configChanges`; its tests module is `manifest_tests` |
| [#5960](https://github.com/DioxusLabs/dioxus/pull/5960) | Keep the native text-selection toolbar in mobile release builds | Release builds removed cut/copy/paste on Android/iOS | open | clean |
| [#5893](https://github.com/DioxusLabs/dioxus/pull/5893) (iOS half, ported) | `UIApplicationSceneManifest` in the generated iOS Info.plist unless the app sets it | iOS 27 SDK apps are killed at launch without the UIScene life cycle | open, targets `v0.7` | Only the Info.plist half: main already has tao 0.37. `InfoPlistData` keeps #5591's `ios_dt` |
| [#5980](https://github.com/DioxusLabs/dioxus/pull/5980) | Ad-hoc re-sign Swift plugin frameworks after `install_name_tool`; keep symlinks when copying app content | On a macOS 27 host every unsigned (simulator) build was killed at launch with `Code Signature Invalid` (`DioxusSwiftPlugins.framework`); signed builds were fine thanks to #5864 | open | Ported its 3 commits (base `d1d883956`; the fingerprint half in its title is not in the branch). `build/apple.rs`: #5864's `sign_embedded_frameworks` and this PR's `adhoc_sign` both append at the end of the file; keep both, then the `tests` module |

## Mobile robustness

| PR | What | Why we carry it | Upstream | Conflict notes |
| --- | --- | --- | --- | --- |
| [#5862](https://github.com/DioxusLabs/dioxus/pull/5862) | Keep `ndk_context` valid across Android activity recreation | A recreated activity left `ndk_context` on a freed activity | open | Main's tao 0.37 upgrade (#5936) already did the core (Application context, `manganis::android::set_activity`); kept main's version. This commit adds only the rest: `with_activity` falls back to the `ndk_context` context, and `navigation\|touchscreen` in `configChanges` |
| [#5886](https://github.com/DioxusLabs/dioxus/pull/5886) | `VirtualDom::remount_render_target` | Needed to redraw a page that lost its nodes | open | Ported to `packages/vdom` (`dioxus-vdom`) |
| [#5863](https://github.com/DioxusLabs/dioxus/pull/5863) | Redraw a webview page that replaces an earlier one | A recreated Android activity showed a blank page for good | open | Only the PR's own two commits (its base is #5862/#5886); clean |
| [#5890](https://github.com/DioxusLabs/dioxus/pull/5890) | Reload a webview whose web content process terminated (iOS/macOS) | Backgrounded iOS apps came back blank | open | Only the PR's own commit; clean |
| [#5812](https://github.com/DioxusLabs/dioxus/pull/5812) | Edits survive edit-websocket reconnects until acknowledged | UI stopped updating after an iOS resume reconnect | closed unmerged by its author 2026-11-24; keep carrying | `edits.rs` is this PR's design plus #5863's page handling (`connect_script` via `connection_details`, `start_new_page`); `forget_webview` also retires the old worker. `app.rs`/`protocol.rs` keep #5863's. CI: main's cache block plus the PR's step |
| [#5714](https://github.com/DioxusLabs/dioxus/pull/5714) | Resolve `main` from the app library, not `RTLD_DEFAULT` | Some Android devices crash at launch on a system library's `main` | open | clean |
| [#5895](https://github.com/DioxusLabs/dioxus/pull/5895) | Interpreter releases removed subtrees, listeners and observers | Memory grew with mount/unmount cycles | open | Generated `native.js`/`hash.txt` conflict with #5812. Without bun, `native.js` is a token-level 3-way merge of both PRs' bun output; `hash.txt` combines both. Regenerated with bun 1.4.5 on the 2026-11-27 rebase, after merging with upstream's pointer capture (#6121) in `native.ts` |

## Build correctness

| PR | What | Why we carry it | Upstream | Conflict notes |
| --- | --- | --- | --- | --- |
| [#6027](https://github.com/DioxusLabs/dioxus/pull/6027) | Fail web builds when `wasm-opt` fails | A failing `wasm-opt` shipped un-optimized wasm (#5705) | open | clean |
| [#5912](https://github.com/DioxusLabs/dioxus/pull/5912) | No wasm debug symbols by default in release | Release wasm kept debug sections unless `--debug-symbols false` | open | clean |
| [#5900](https://github.com/DioxusLabs/dioxus/pull/5900) | Hash bundled JS by its esbuild output | Changed imported JS kept the old hashed URL | open | clean |

## Our own patches

| Commit | What | Why we carry it | Upstream |
| --- | --- | --- | --- |
| `g3: let props be named owner or render_fn` | The props builder binds its own `owner` and `render_fn` under reserved names; test in `vdom-macro/tests/builder_names.rs` | A component with a `ReadSignal` prop and a prop called `owner` stopped compiling (0.7.9 read `self.owner`). Found in swift-circuits' `ProfileForm` | not reported yet |
| `g3: resolve default-members from the workspace root` | `dx` joins `default-members` to the workspace root before canonicalizing | `dx build` run from a member's folder panicked in `workspace.rs` on an `unwrap()`. Found in swift-circuits | not reported yet |
| `g3: bind hydrated elements under their own anchor` | Markerless hydration takes an element's id only from anchors that own its attributes; unit test in `web/src/hydration/walk.rs`, browser case in `markerless-hydration-edges` | An element with dynamic attributes and a dynamic child before a static child was bound under the child's anchor id, leaving its own id unbound. Replacing it after a server-rendered load threw in the interpreter (`insertBeforeTop`) and froze the page. Found deleting an account in media-mancer | not reported yet |
| `g3: skip Windows import entries in the asset scan` | `dx` ignores `__imp___ASSETS__…` symbols; test in `cli/src/build/assets.rs` | Windows links emit import entries that point at asset bytes. `dx` tried to read them as assets and warned "Failed to deserialize as SymbolData" on every server build | not reported yet |
| `g3: keep generated Info.plist keys in macOS bundles` | `dx bundle --macos` adds the keys `dx build` writes (URL schemes, permission usage strings, `[macos.plist]`, raw plist) that its own Info.plist lacks; its own keys win. Test in `dx/src/bundler/macos.rs` | The bundler wrote a smaller Info.plist of its own, so a bundled `.app` got no deep links and macOS refused its location requests without a prompt. Found testing g3-native-plugins' macOS test bed | not reported yet |
| `g3: ad-hoc sign macOS bundles without a signing identity` | `dx bundle --macos` with no identity signs the frameworks, the executable and the `.app` ad-hoc (`codesign --sign -`), without the hardened runtime; tests in `dx/src/bundler/macos.rs` | The bundle was left as the linker signed it: the executable alone, under a made-up identifier, Info.plist unbound. `codesign --verify` rejected it, and macOS's UserNotifications refused to ask for permission. Found moving g3-native-plugins' macOS notifications to UserNotifications. `dx build`/`dx serve` without `--codesign` still leave their `.app` unsigned | not reported yet |
| `g3: make hot-patching opt-in for fullstack apps` | `dx serve` defaults `--hot-patch` to off when the app has a server, as its help text said | Upstream turned it on by default; on media-mancer a patch left the dev server running with no backend ("Backend not ready") | upstream's choice; revisit when fullstack patching is reliable |
| `g3: export IndexHtml` | `dioxus_server::IndexHtml` is public | `ServeConfig::with_index_html` takes one, but the type was crate-private, so no app could call it. media-mancer's info site uses it to render pages that load no script | not reported yet |
| `g3: prefix SSG requests with the base path` | `dx build --ssg` asks `<base>/api/static_routes` and renders `<base><route>` | The server nests its whole router under `[web.app] base_path`, so SSG with a base path got empty responses ("Failed to parse static routes"). Found building media-mancer's info site | not reported yet |
| `g3: let an app declare its own orientations` | An app's `UISupportedInterfaceOrientations` (or `~ipad`) in `[ios.plist]` replaces dx's default instead of being written a second time; the generated Android `MainActivity` drops a manifest orientation lock on screens 600dp and wider | Phones were awkward in landscape with g3-ui, so the apps lock iPhones and Android phones to portrait while tablets rotate. The plist had both keys, which App Store validation rejects; Android 16 already ignores the lock on large screens, and this does the same on 8–15 | not reported yet |
| `g3: keep a WebView playing media running when its Activity pauses` | `dx` passes wry a `RustWebView` extension whose `onPause` does nothing while the `dioxus.webview.keep_running` system property is `"true"`; g3-native-plugins' media sets it while playback is active | wry 0.57 pauses the WebView with the Activity, which 0.53 did not, and Chromium pauses the page's video when that happens. Tawny's audio cut out on every app switch and screen-off until the plugin resumed it | not reported yet |
| `g3: let held edit frames be flushed` | Edit-socket frames waiting for an animation frame go through `queuedBytes` again, and `flushQueuedBytes` applies and acknowledges them; a 100 ms timer applies them when no frame comes | #5812 applied each frame in its own `requestAnimationFrame`, out of reach of g3-route-transitions, which flushes `queuedBytes` inside a view transition's update callback, where frames do not tick. A frame that arrived as a navigation started was never acknowledged, the renderer runs no task until it is, so the route never changed and Chromium aborted the transition after 4 s. Tawny on Android froze opening most videos. Rebase note: belongs with #5812 | not reported yet |
| `g3: lay out viewport-fit=cover pages edge to edge on iOS` | An iOS-only initialization script reports the page's effective `viewport-fit` over IPC (`ios_viewport_fit`); for `cover`, `dioxus-desktop` sets the WebView scroll view's `contentInsetAdjustmentBehavior` to `.never` and resizes the WebView by a point and back so WebKit sizes the layout viewport again (`packages/desktop/src/ios_viewport.rs`). A page without `cover` is left as WebKit set it | WKWebView sizes the layout viewport for the safe area once, before the page loads, and does not redo it when `viewport-fit=cover` (added by g3-ui after load) switches the scroll view to `.never`. Every app's page was 839pt tall on a 932pt iPhone 16 Plus, drawn from the top edge, so a black band showed under the tab bar. `env(safe-area-inset-*)` still reports the insets | not reported yet |
| `g3: stream hotpatch dependency archives` | `build/fat_archive.rs`: `dx` streams input rlibs and the combined archive through buffered files; only a completed archive replaces the cache | Avoids retaining a potentially hundreds-of-megabytes archive plus a complete input rlib in RAM during fat linking. Five focused archive tests cover output compatibility, large members, replacement, and failed-input cleanup. Rebase 2026-11-27: upstream #6138 rewrote the same loop to take rlibs from cargo's build dir (`is_cargo_built_rlib`, now `pub(super)`); `build_fat_archive` takes `workspace.build_dir` and uses that test | not reported yet |
| `g3: spell Android NDK paths one way` | Android SDK/NDK paths from the environment are canonicalized, and the Android link flags (`-landroid`, `--sysroot`, `--export-dynamic`, ...) go to the app crate's `cargo rustc` args instead of `RUSTFLAGS` | `ANDROID_HOME` as `C:/Users/..` in one shell and `C:\Users\..` in another changed `RUSTFLAGS`, which cargo hashes into every crate: a full rebuild and a second ~2.5 GB copy of the Android build in ad-sentinel. Changing the flags costs one full Android rebuild after upgrading. Rebase 2026-11-27: upstream #6051 added 16 KB page-size flags to the `RUSTFLAGS` block this removes; they are in `android_link_args` | not reported yet |
| `g3: clean stale artifacts in dx's build folders` | Each cargo build records the unit hashes it used, fresh or rebuilt, in `target/<triple>/<profile>/.dx-gc.json` (and the host `target/<profile>/`). About once a day, after a successful build, dx deletes units no build used or rewrote in `DX_GC_DAYS` days (default 7, `0` disables), incremental caches superseded by a newer one for the same crate, and old `-Csave-temps` codegen objects. Only dx's own platform profiles; plain `dev`/`release` are left alone | Cargo never deletes old build variants, so profile edits, feature changes and dependency bumps leave full copies behind for good. In tally, 3.6 GB of the 7.9 GB desktop folder was unused; swift-circuits had 1.5 GB of save-temps objects over a week old | not reported yet |
| `g3: deliver mounted events without posting their reply` | `addTopForeignEventListener` in `interpreter/src/ts/core.ts` calls `sendSerializedEvent` for `mounted` and no longer passes its return value to `window.ipc.postMessage`; `core.js`/`hash.txt` regenerated with bun 1.4.5 (other bundles came out byte-different only in minifier style and were left as they were) | The reply object is not a message. Android's web view threw `Error processing argument at index 0` on it, which abandoned the rest of the frame's edits: a page with an `onmounted` handler never appeared. Found opening the reader in keyscribe on Android; upstream `main` has the same line | not reported yet |
| `g3: draw every platform's icon from any image` | `build/icon.rs` gains `Source::pick` (first SVG in the list, else the largest readable image; missing files and `.icns` are passed over), `Source::ico` and `Source::opaque`. Android uses it and now creates `mipmap-anydpi-v26` on the raster path; Windows makes an `.ico` when none is listed; iOS takes an SVG too and puts a transparent icon on white with a warning instead of failing. Icons that are not square are fitted, not rejected. Five unit tests in `build/icon.rs` | A `[bundle] icon` list with only a PNG failed the Android build (`Failed to initialize build directory: os error 3`), an SVG-only list gave Windows the default icon and iOS none, and each platform wanted its own format. Found adding Android to keyscribe | not reported yet |
| `g3: render a fullstack page that has no hydration data` | `web/src/lib.rs`: a fullstack client hydrates only when the page has `initial_dioxus_hydration_data`; otherwise it renders from scratch, still with the fullstack document and history | A packaged web build (tawny's hosted mode: the web client served to the Android app's own WebView from a static index) panicked reading hydration data no server wrote, and without the fullstack document every `document::eval` was a no-op | not reported yet |
| `g3: let the navigation handler keep http pages in the webview` | `desktop/src/webview.rs` asks the app's `with_navigation_handler` before sending an http(s) or mailto URL to the browser, as that method's docs say | The handler was never consulted for http(s), so an app could not navigate its own webview to a page it serves from 127.0.0.1 (tawny's hosted mode) | not reported yet |
| `g3: give the NDK clang a GNU-quoted response file on Windows` | `cli/src/cli/link.rs`: on a Windows host linking for Android, dx writes the linker arguments to `<args file>.gnu.rsp`, quoted the GNU way, and passes that; rustc's own response file is left as it was. Two tests in `gnu_response_file_tests` | The NDK's clang reads `@file` with GNU quoting, which ate every backslash in the Windows paths, so a fat-LTO Android release failed to link. Found measuring tawny's release build | not reported yet |
| `g3: honor --fullstack false` | `cli/src/cli/build.rs`: the `--fullstack` flag, when given, wins over the `fullstack` feature in deciding whether to build a server | `--fullstack false` still built a server for an app whose `dioxus` dependency enables `fullstack`, minutes of work for a phone build that ships none | not reported yet |
| `g3: let liveview's dioxus.recv wait for its reply` | `liveview/src/query.rs`: `recv` polls the queue every 16 ms and resolves with any message, falsy ones included | It checked once after 50 ms and then spun the main thread, so the WebSocket could not deliver the reply it was waiting for, and `0`, `false` or `null` never ended the wait | not reported yet |
| `g3: a NativeActivity for --renderer native on Android` | `dx/src/build/android.rs`, `dx/src/build/request.rs`, `dx/assets/android/NativeMainActivity.kt`: the build request keeps the renderer it chose, and an Android build for the native renderer with no `android_main_activity` of its own gets a NativeActivity (a copy of the Gateway3B Blitz fork's `blitz-shell/android/MainActivity.kt`) instead of the web view's `WryActivity` | An app whose Dioxus.toml serves both renderers (Swift Circuits) could not name its activity per renderer, and the native build started a `WryActivity` that found no `Rust.onCreate` and crashed | not reported yet; depends on the Blitz fork |

## Not carried

- Wasm splitting PRs (#5770, #5771, #5772, #5795, #5975, #5990, #5991, #5992,
  #5738, #5668): on hold until a spike shows fullstack + split hydration works.
- #5587 (background throttling, macOS hosts only) and #5475 (signal rerun
  scoping; no measured gain for us).

## How to update

```bash
git fetch origin
git rebase origin/main
```

- Drop each commit whose PR merged upstream (the rebase reports it empty, or
  drop it with `git rebase --onto`), and update its row here.
- Re-check the conflict notes above when a rebase stops; most conflicts come
  back in the same files.
- Re-run `cargo check -p dioxus-desktop -p dioxus-cli -p manganis` and
  `cargo check -p dioxus --features web --target wasm32-unknown-unknown`.
- Tag every state anything consumes as `g3-YYYY.MM.DD` and pin that tag's
  commit. A rebase rewrites `main`, and Cargo cannot fetch a commit no branch
  or tag reaches.
- Build `dx` from the same commit as the libraries.
