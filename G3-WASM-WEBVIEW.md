# Wasm in the WebView: design

Status, 2026-12-10: phase 1 prototype built (e6e0f9e4c): `packages/hosted`,
`Config::with_start_url`, and `dx build/bundle --hosted` for Android. Tawny runs
hosted on the phone emulator: page, sign-in, session and video through the
proxy work; plugins, back and the app's host routes do not exist yet. First
numbers are in Tawny's `docs/android-performance.md`. The prototype keeps an
empty VirtualDom behind the window instead of `launch_host` without one, and
`dx serve --hosted` is not built.

2026-12-11: phase 1's gates pass on the OnePlus (Tawny's
`docs/android-performance.md`): hosted is faster at every interaction, cold
start is within 150 ms of native (+44 to +102 ms), and video plays through the
host without stalls.

2026-12-11, phases 2 and 3 built (checked on the phone emulator): the plugins
cross to the host (g3-native-plugins `hosted-page`/`hosted-host`,
g3-route-transitions `hosted`): Back, dark mode, the media session, deep
links, clipboard, external links. Tawny's own features have host routes:
on-phone resolving, export, the backend choice and device backend, the library
move, the updater, and the per-device "Run in the WebView" setting. Left:
a week of daily use on the phone, then phase 4 (`dx serve --hosted`, iOS).

2026-12-11, phase 4 on Android: `dx serve --android --hosted` works on the
phone emulator with Tawny (see "Developing"): the app opens while the page
builds, RSX edits hot-reload on the device, and a Rust edit rebuilds and
reloads the page with the session kept. Wasm hot patching is off by default
(`--hot-patch` turns it on; Tawny's patch fails in subsecond, as on the web).
Left for the Mac: iOS (`dx build/serve --ios --hosted`, the bundle's `www/`,
the simulator's and a device's route to the devserver).

2026-12-11, iOS on the simulator (iPhone 16 Plus, iOS 18.6): `dx build --ios
--hosted` and `dx serve --ios --hosted` work with Tawny. The host reads the
page from `www/` under the app bundle's `assets/`, where dx puts it; the
simulator shares the Mac's network, so the host reaches the devserver at
127.0.0.1 as Android does through `adb reverse`. Checked: the page through the
proxy (feed, search, a guest session), video playback through the proxy, a
link out to Safari (through the navigation handler), RSX hot reload on the
simulator, and that Settings offers no on-phone resolving there.
g3-native-plugins' `hosted-host` now builds for iOS too. An iPhone reaches the
devserver over the local network: `dx serve --ios --hosted --device <name>
--addr 0.0.0.0` gives the host this Mac's address (built, not yet tried on a
device). Left: a physical iPhone, Tawny's export on iOS, and the bridged
plugin calls one by one on iOS (Back, the media session and background audio,
deep links, clipboard).

2026-12-11, hosted is the main way the g3 apps run, and desktop joins it:
`dx build/serve --hosted` takes `--windows` (and `--macos`, `--linux`). The
host finds `www/` through the asset resolver on every platform but Android, so
it is wherever dx puts `assets/`. Tawny runs hosted on Windows (`dx build
--windows --hosted`, and `dx serve` with RSX hot reload). `#[host]` functions
replace hand-written host routes for app code (see "Host functions"), and
g3-native-plugins' storage works on Windows and macOS. Next: port the other
Dioxus apps.

## Why

A Dioxus mobile app today runs Rust natively and drives the page across the
WebView bridge:

- Every DOM event reaches Rust as a synchronous XHR to `/__events`
  (`packages/interpreter/src/ts/native.ts:604-628`).
- Edits come back over a WebSocket on 127.0.0.1 (`packages/desktop/src/edits.rs`).

That round trip is why the g3 crates and the apps carry page-side scripts for
anything that must feel immediate: g3-ui's swipe and drag scripts, the
stand-in toast, Tawny's player controls, and the idle-time cache writes. Each
of these says in a comment that it exists because a Rust handler blocks the
page.

The alternative is to run the app's **web build** (Rust compiled to wasm,
rendered by `packages/web`) inside the WebView. A native **host** sits beside
it for what a page cannot do.

It was measured on 2026-12-10 (`tawny/docs/android-performance.md`):

- **On a 2024 flagship phone** it was faster at every interaction: 25–45 ms
  sooner, and half the dropped frames opening the player.
- **On a 2019 32-bit tablet** it was worse: Rust's handlers ran 300–580 ms on
  the page's thread.

So this design is a **flagged prototype**, not a replacement. The native
mobile build stays the default until the prototype holds up on the phone.

The tablet is no longer a gate (decided 2026-12-10). It is a 2019 32-bit
device far below anything the apps target, and its numbers have misled
earlier decisions. Development and functional checks run on a 64-bit phone
emulator (`Hosted_Perf_API_35`: x86_64, 1080×2400, 4 GB); timing that
decides anything comes from the phone.

November's attempt (Tawny's "hosted mode", reverted) is the starting point.
Its lessons are the constraints below.

## Constraints

1. **Nothing synchronous between the page and native code.** In November, a
   plugin call that waited on Android's main thread took 360–520 ms under
   load, and a once-a-second deep-link poll froze the page.
2. **One origin for the page and its API.** The wasm fullstack client builds
   server function and WebSocket URLs from the path alone
   (`packages/fullstack/src/client.rs:181-211`,
   `payloads/websocket.rs:610-631`), and ignores `set_server_url`. Whatever
   serves the page must also answer `/api/...`.
3. **Request bodies.** wry's Android custom protocol never passes a request
   body (`wry/src/android/binding.rs:170`), and its responder blocks a thread
   for up to 30 s. The page cannot be served through `dioxus://` on Android.
4. **The page's storage must survive launches.** localStorage and IndexedDB
   (g3-cache's web backend) are per origin, and the origin includes the port.
5. **Mainline Dioxus has none of this.** Everything sits behind a feature. The
   existing mobile build, and the scripts that hide its latency, stay until
   the prototype replaces them.

## Shape

```
┌──────────────── Android / iOS app (one APK / IPA) ─────────────────┐
│                                                                    │
│  WebView ── http://127.0.0.1:<app port>/ ──►  Host (native Rust)   │
│  ┌──────────────────────────┐                ┌───────────────────┐ │
│  │ Page: the web build      │  GET /, assets │ serve www/ from   │ │
│  │ wasm + packages/web      │ ─────────────► │ the bundle        │ │
│  │ router, g3-ui, g3-cache  │  /api/...      │ proxy to backend  │ │
│  │ (IndexedDB)              │ ─────────────► │ + cookie jar      │ │
│  │                          │  /__g3/...     │ plugin bridge     │ │
│  │                          │ ◄────────────► │ event socket      │ │
│  └──────────────────────────┘                │ app extensions    │ │
│        ▲ evaluateJavascript (existing        └───────────────────┘ │
│        │ Kotlin/Swift plugin events: back,             │           │
│        │ safe area, media)                             ▼           │
│                                        backend: remote server, or  │
│                                        the on-device backend       │
└────────────────────────────────────────────────────────────────────┘
```

- **Page:** the app's web build, compiled with a `hosted` feature. It is a
  normal web client: browser router, real history, IndexedDB cache, its own
  cookies with the host.
- **Host:** a native Rust binary with no VirtualDom. It opens the WebView and
  runs a small HTTP server on 127.0.0.1, which:
  - serves the bundled web build;
  - proxies the API to the chosen backend;
  - answers plugin calls;
  - runs whatever the app needs natively (Tawny: the device backend,
    on-phone stream resolving, video export).

### Why a localhost server, not the custom protocol

- **Bodies and streaming:** a localhost server gets request bodies and
  streams on both platforms. Android's custom protocol does not (constraint 3).
- **Same origin:** it gives the page and its API one origin, so server
  functions, WebSockets and cookies work unchanged (constraint 2).
- **Same on every platform:** Android, iOS and desktop share one code path.
  Frando reported on the Dioxus Discord that a localhost WebSocket gave
  consistent performance across platforms, unlike each platform's own IPC.
- **Already allowed:** the dx Android template already permits cleartext to
  127.0.0.1 (`network_security_config.xml`). iOS ATS allows local networking.

`WebViewAssetLoader` (wry `with_asset_loader`) was considered instead. It
serves APK assets fast on a stable https origin, but the API would then be
cross-origin to the host, and the wasm client only calls its own origin
(constraint 2). Working around that needs a fork change to the fullstack
client, CORS on the host, and cross-site cookies, which a WebView sends only
when its third-party cookie setting allows. It is Android-only too.

### The port and the page's storage

The host listens on a **fixed port per app**, derived from the app id: a hash
into 20000–59999. The page's origin, and with it localStorage and IndexedDB,
therefore stays the same across launches.

If that port is taken, the host tries the next few ports in a fixed order.
On a fallback launch the page starts with empty storage. That is acceptable
only because of this rule:

**The page's own storage is a cache. Anything that must survive lives in the
host.** That covers:

- the backend choice;
- the session;
- per-device settings that matter;
- downloads' index.

The host pushes them to the page at start (see "Startup state").

### Security

Any app on the device can connect to 127.0.0.1, so the host trusts nothing
by default:

- **Per-launch secret:** the host generates a random token and starts the
  WebView at `/__g3/enter?t=<token>`. That sets an `HttpOnly; SameSite=Strict`
  cookie and redirects to `/`. Every other request without the cookie gets
  `403`. The token is never stored.
- **Host header:** must be `127.0.0.1:<port>`, which stops DNS rebinding.
- **Origin on the host's own routes:** `/__g3/*` and app routes reject any
  `Origin` that is not the page's.
- **The page never holds the backend session.** The proxy keeps it in the
  same Keychain/KeyStore cookie jar the native build uses today
  (`dioxus-cookie` `KeyringCookieStore`). Switching an install between the
  native build and hosted keeps the user signed in.
- **Navigation:** only the host origin stays in the WebView. Other http(s)
  links go to the system browser, through the existing navigation handler
  (g3 patch "let the navigation handler keep http pages in the webview").

### The API proxy

- **What it does:** `/api/*` (and any prefix the app registers) is forwarded
  to the backend URL: a remote server, or the on-device backend's
  `127.0.0.1:<port>`. Bodies, streaming responses, SSE and WebSockets pass
  through.
- **Origin header:** the proxy drops the page's `Origin`. The server already
  treats a request without `Origin` as a native client (g3-auth `csrf.rs:15-17`),
  and the host has enforced its own origin check before forwarding.
- **Large media:** in-app proxying costs a copy. URLs that carry their own
  token, such as Tawny's playback proxy URLs, may go straight to the backend.
  The app decides which; the default is to proxy. Measure segment throughput
  and the host's CPU while a video plays, on the phone, in phase 1.

### The plugin bridge

- **Page → host:** a page→host call is a `fetch` POST to
  `/__g3/native/<plugin>/<method>` with a JSON body.
  - It is always async. There are no synchronous calls and no eval-and-wait.
  - g3-native-plugins gets a `hosted` feature with two halves: a wasm client
    and a host router that calls the existing JNI/Swift code.
- **Rust API:** g3-native-plugins' API is synchronous today. Under `hosted`:
  - **Commands** become fire-and-forget: external URL, clipboard, share,
    media prepare and active/clear, updater install.
  - **Queries** answer from a snapshot that the host pushes at start and
    keeps current over the event socket: appearance, safe area, updater
    state, the deep-link queue.
  - Anything that cannot fit either shape gets an `async fn` under `hosted`.
- **Host → page, two paths:**
  - **Existing direct evals:** the Kotlin/Swift plugins that already
    `evaluateJavascript` into the WebView (back's `g3nativeback`, safe-area
    variables, media's player events) keep working unchanged, because the
    WebView is the same.
  - **Event socket:** everything else goes over one WebSocket,
    `/__g3/events`, in place of the polling that exists today (deep links
    once a second, updater state every 500 ms).

### Startup state

When the host serves `index.html`, it adds one inline script,
`window.__g3host = {…}`, holding:
- the host ABI version and platform;
- dark mode and safe-area insets;
- the backend mode;
- app-specific values.

The page reads it synchronously at boot, so the first render needs no round
trip.

### Back

- **Android:** Back dispatches `g3nativeback` into the page, as today.
- **g3-route-transitions:** its `native-back` currently compiles only for
  android/ios targets. Under `hosted` it compiles for wasm too:
  - the page handles the event with its own router, with no `dioxus.send`
    round trip;
  - when nothing in the page takes it, the page posts `back/fall_through`
    and the host lets the activity finish.

### Startup time

The page's wasm has to compile on every cold start: 3.3 MB for Tawny's
size-optimised build.

- **Code cache:** the host serves the wasm as `application/wasm`, with a
  content hash in the name and `Cache-Control: immutable`. The WebView's
  code cache then keeps the compiled module after the first launch.
- **First paint:** the existing native background color and first-paint head
  keep the screen from flashing while it loads.
- **Target:** cold start within 150 ms of the native build on the phone.

## Host functions: `#[host]`

What a page cannot do itself (a file dialog, the phone's own resolver, a
licence check against the machine) runs in the host. An app writes it once:

```rust
#[host]
async fn set_hosted_mode(on: bool) -> Result<(), HostError> {
    g3_native_plugins::KeyValueStore::new()
        .set("app.hosted", if on { "on" } else { "off" })
        .map_err(HostError::new)
}
```

and calls it from any component, the same in every build:

- **A hosted page** (wasm, `dioxus/hosted-page`): a `POST` to the host at
  `/__host/fn/<module path>::<name>` with the arguments as JSON; the answer
  comes back as `Result<T, HostError>`.
- **The host** (`dioxus/hosted`): runs the body. `#[host]` registers the
  function (`inventory`), and `dioxus::hosted::launch` mounts every one, so
  there is no router to write.
- **A native build that is not hosted**: runs the body directly.
- **A plain browser**: `Err(HostError::unavailable())`; the body is not
  compiled for wasm at all, so it can use native-only crates.

Which branch runs is chosen by how `dioxus-hosted` was built (its `page` and
`host` features, through helper `macro_rules!`), not by the app's feature
names. `dioxus::hosted` is in every build for this; only its `host` part
(axum, the WebView launch) and `page` part (fetch) are behind features.
Arguments and the `Ok` value are owned, `Serialize` and `DeserializeOwned`,
like server function arguments; the body's future is `Send`. `HostError`
takes any `std::error::Error` through `?`, like `anyhow::Error`.

Hand-written routes (`HostConfig::with_routes`) stay for what is not a call
and an answer: a stream, or the plugins' event socket.

## Developing: `dx serve --hosted`

`dx serve --android --hosted` is `dx serve --web` for the page, plus the host
on the device:

- dx serves the page (the web build with `hosted-page`) from its devserver,
  with the same rebuilds, RSX hot reload and hot patches as the web.
- dx builds the host once (`hosted-host`, no bundled `www/`), installs and
  opens it. The devserver address is baked in as `DIOXUS_HOSTED_DEVSERVER`:
  `127.0.0.1` on Android (with `adb reverse` on the devserver port) and on
  the iOS simulator (which shares this machine's network); this machine's
  local network address for an iPhone (`--device`), which needs the devserver
  listening there (`--addr 0.0.0.0`).
- The host stays the page's origin (its storage, cookie and plugins are the
  real ones). It forwards the page's files (`/`, `/assets`, `/wasm`, root
  files) and the devtools socket (`/_dioxus`) to the devserver, and everything
  else to the backend as in a release build. Its own window does not join the
  devtools socket: it has no app of its own to reload.
- Host code (`hosted-host` routes, plugins' host side) is built once: after
  changing it, restart `dx serve`. Rebuilding the host on change, the way
  fullstack rebuilds its server, comes with `#[host]` functions.

## Updates

Two things ship, and they update separately:

- **The page** (wasm, JS, CSS: everything in `www/`) updates over the air,
  the way Expo updates a JS bundle. Built 2026-12-12:
  - **Publishing.** A release lists one page per platform under `pages` in
    its update feed, beside the app's `platforms`: `{version, abi, host_min,
    url, signature}`. The page is zipped by `releases/scripts/page-archive.mjs`
    from `target/dx/<app>/release/web-hosted/public` and signed with the
    updater's minisign key. `publish-local.mjs --page <target>=<zip>
    --page-abi <n>` adds pages to a full release; their `host_min` is the
    release's own version, so they reach no older host. `--page-only`
    publishes pages alone, for the hosts of the current release.
  - **Fetching** is the host's own (`packages/hosted/src/page_updates.rs`,
    moved from g3-native-plugins' updater 2026-12-14 so hosted mode and its
    page updates could go upstream together). It is on with no app code
    when `Dioxus.toml` has `[hosted.page_updates]` (`endpoint`, `pubkey`,
    and a store build's `variant`), which dx builds into the host with the
    app's version; or at run time with `dioxus::hosted::pages::configure`
    or `HostConfig::with_page_updates` (g3-brand's `page_updates` does this
    for g3 apps, from their release feeds). At launch, and on
    `pages::check()`, the host reads `pages` from the manifest (the rest of
    the file is ignored, so an app updater's release feed serves too) and
    takes the entry for its platform (`pages["android"]`, or
    `pages["android-google_play"]` with a variant) that has this host's
    `abi` (`pages::ABI`) and a `host_min` the app meets, is newer than both
    the app and the installed page, and was not rejected before. It
    downloads it with the host's request client, verifies the minisign
    signature (Tauri's signing tools work), and installs it. Nothing asks
    the user.
  - **Keeping** is `packages/hosted/src/pages.rs`. The page is unpacked into
    the app's data directory (`<data>/dioxus-hosted/pages/page-<version>`)
    and served from the next launch, whole: a file it lacks is not taken
    from the bundle. Once its first render is done, the page posts
    `/__g3/ready` (`dioxus` wraps the root of a `hosted-page` build). A page
    that has not reported in after two launches is rejected, and the bundled
    page is served again. A new host drops every installed page; hosts are
    told apart by their bundled `index.html`, which names the build's hashed
    files. `__g3host.page` tells the page which installed page it is, or is
    `null`.
  - **What `abi` and `host_min` guard.** `abi` covers the page-host protocol
    in this crate. Everything app-specific (a new `#[host]` function, host
    route, plugin or native library) is guarded by `host_min`: a page goes
    only to hosts at least as new as `host_min`. The publisher sets it from a
    fingerprint of the native side (`releases/scripts/host-fingerprint.mjs`:
    the protocol, the app's host-side sources and manifest, and the locked
    shared crates with a host side). While the fingerprint stays the same,
    each release's page keeps the previous page's `host_min`, so installs of
    earlier releases take it over the air. A changed fingerprint starts again
    at the release's own version, and a page-only release is refused.
- **The host** (Rust and Kotlin/Swift) updates only as an app release: the
  existing updater on a sideloaded Android build or a Windows install, the
  store elsewhere. Store builds take pages too (2026-12-12): from their
  channel's feed, and only the page published for their store (a `variant`:
  `pages["android-google_play"]`), since a page is built for one
  distribution.
- **The backend** is separate again, deployed as it is now. The page calls it
  through the host's proxy, so its API must stay compatible with pages still
  in the field, as with the web build today.

Store rules allow this for interpreted code and web content (Apple's developer
agreement on interpreted code, App Review 2.5.2,
and Google's policy on code downloaded outside the store); wasm in a WebView
is web content. Sideloaded builds have no such limit.

## Pieces and where they live

| Piece | Where | Notes |
| --- | --- | --- |
| WebView without a VirtualDom | this fork, `packages/desktop` (`launch_host(HostConfig)`) | Today `launch` always builds a VirtualDom (`launch.rs:212-237`) and the start URL is fixed (`webview.rs:502`). Needs a start URL, the navigation handler, and the existing activity patches (ndk_context, keep media running, reload after the content process dies: reload the start URL, not `BASE_URI`) |
| Host server: assets, secret, proxy, cookie jar, event socket, `__g3host` | this fork, new package `packages/hosted` (crate `dioxus-hosted`: axum + reqwest + dioxus-cookie), re-exported by `dioxus` under a `hosted` feature | Reads `www/` from the APK assets (AssetManager) or the iOS bundle. In the fork rather than a g3 crate because dx builds and bundles it, and `launch_host` sits next to it |
| Plugin bridge | g3-native-plugins `hosted` feature | Wasm client + host router, per plugin |
| Back on wasm | g3-route-transitions `hosted` | As above |
| Bundling | dx: `dx build --android --hosted` and `dx serve --android --hosted`, from phase 1 | dx builds the web client (the app's web features plus `hosted-page`), puts its `public/` into the Android assets as `www/` (iOS: the bundle), then builds the host (mobile features plus `hosted-host`). dx has no combined build today (`cli/build.rs:71-74`); `--fullstack` already builds two targets, and `--hosted` follows that pattern with web + mobile. `serve` serves the page from the devserver; see "Developing" |
| App extensions | each app, `host` module | Routes under `/__<app>/` plus startup values |

### Feature flags

- **Dioxus:** a `hosted` feature on the `dioxus` crate brings in
  `dioxus-hosted` and `launch_host`. dx's `--hosted` turns the app's two
  features on; no app passes them by hand.
- **The app:** gets `hosted-page` (the web build plus g3's `hosted` client
  halves) and `hosted-host` (added to its existing `mobile` build).
- **The host binary is the existing native mobile build** plus `hosted-host`.
  At launch it either runs the native UI as today or starts the host. Which
  one is a per-device setting ("Run in the WebView (experimental)"),
  defaulting off.
  - One APK can then be compared both ways on the same device.
  - The cost is the web bundle in the APK (~3–6 MB).
- **Without `hosted-*`,** nothing changes for any app or for mainline Dioxus.

## Tawny mapping

Each Android-only piece moves to the host as follows:

| Today (native build) | Hosted |
| --- | --- |
| `server_url` picks the backend and calls `set_server_url` | The host owns the backend choice. The page reads it from `__g3host` and changes it with `/__tawny/backend` |
| Device backend (`libtawny_backend.so` via libloading, 127.0.0.1:48080) | Unchanged, loaded by the host, which proxies to it |
| `local_streams` (Chaquopy yt-dlp over JNI) and `local_relay` | `/__tawny/resolve` on the host, async. The relay stays as it is (its own port, CORS `*`) |
| `video_export` | `/__tawny/export/begin`/`finish` on the host; chunks still go to the relay |
| `library_move` | `/__tawny/library/move` on the host |
| Media session, PiP, system bars (hidden buttons and plugin calls) | Bridge commands. MediaPlugin's own evals into `#tawny-player video` keep working |
| Deep links (`take_link` polled every second) | Event socket |
| Updater (500 ms poll) | Snapshot plus event socket |
| `nativeSessionRefresher` over `dioxus.send` | The web path: the transport fetches `refreshUrl` through the proxy |
| Session cookie in the native jar, WebView fetches get 401 | The proxy adds the session to every request, so page-side fetches to guarded endpoints just work |
| redb cache | g3-cache's IndexedDB backend (needs the fixed port) |

After the prototype, Tawny's bridge-only workarounds can be dropped under
`hosted`:
- `nativeSessionRefresher`;
- the cache's idle-time write delay;
- `tawny_mouse_navigation.js`'s `dioxus.send`;
- the hidden native buttons.

The page-side gesture scripts stay, since the web build uses them too.

## The slow-device problem

On the Tab A, Rust's handlers took 300–580 ms, and compiling for speed changed
that by 5–10%. The tablet is no longer a target, but the same work runs on
every device, so where that time goes still matters:

- Record a DevTools performance trace of each slow interaction in the hosted
  page, on the emulator during development and on the phone for numbers.
- Split the time into wasm, the interpreter's DOM calls, and style and layout.

If DOM edits dominate, these are levers that also help the web build:
- fewer edits per interaction, such as stable keys and not re-rendering the
  whole feed for one card;
- batching edits per frame. `packages/web` flushes once per render, and its
  rAF batching is commented out (`web/src/lib.rs:256-271`).

The per-device setting remains the fallback for any device where hosted
loses.

## Phases and gates

1. **Prototype**, developed on the phone emulator:
   - fork `launch_host`;
   - `packages/hosted` (assets, secret, proxy, cookie jar, `__g3host`);
   - dx `--hosted` for Android;
   - Tawny's page and host with no plugins, built by `dx build --android
     --hosted`;
   - device backend and remote backend;
   - measure the five interactions plus cold start with
     `scripts/measure-android.mjs` and a DevTools trace of each.
   Gate (numbers from the phone; the emulator until it is available):
   - the phone keeps its lead over the native build;
   - cold start is within 150 ms of native;
   - video plays through the proxy without stalls.
2. **Plugins:** back, appearance, safe area, external URL, clipboard,
   storage, media, deep links, updater. Each one goes over the bridge with
   no synchronous calls.
3. **Tawny's host extensions:** on-phone resolving, export, library move.
   Then the per-device setting, and a week of daily use on the phone.
4. **iOS.** Only after 3 holds up.

## Risks

- **Port collisions** move the origin and empty the page's cache for that
  launch (rare; mitigated by the storage rule).
- **Two runtimes in memory:** the host's Rust and the page's wasm. Measure
  RSS on the phone in phase 1.
- **Proxying video segments** costs CPU on slow devices. Token URLs can go
  direct.
- **The OS can kill the WebView's process in the background.** The host
  reloads the start URL. The page must restore from its route and the host's
  state, and the player resumes from the host's media session.
- **Two builds per release:** web and host, built together by the recipe and
  then by dx. The host checks `__g3host`'s ABI version against the page.
- **Over-the-air pages** must never strand a host: see "Updates".
