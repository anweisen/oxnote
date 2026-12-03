# UI and rendering stack: claim verification

Checked 2026-12-03 against primary sources (source trees cloned at HEAD that day, crates.io API, GitHub API, vendor docs). Zed checked at commit `0df3247` (2026-12-03), winit at master (2026-12-02), kvark/blade at master (2026-11-27), gpui-mobile at master (2026-11-26), Makepad at master (2026-12-02), UniFFI at main.

Verdicts: CONFIRMED / PARTLY / REFUTED / UNVERIFIED.

| # | Claim | Verdict |
|---|---|---|
| 1 | Discord's Rust client uses GPUI, not Tauri; not released | CONFIRMED (date and "in testing" need correcting) |
| 2 | GPUI usable standalone; crates.io; platforms; backends | PARTLY (crates.io release is stale; Linux is now wgpu, Windows is D3D11) |
| 3 | GPUI has no web/WASM target | REFUTED |
| 4 | `gpui-mobile` runs GPUI on iOS/Android | CONFIRMED (early; no Pencil data); also Zed now has an in-tree `gpui_ios` |
| 5 | GPUI exposes pen pressure/tilt | REFUTED as a capability (only touch force on iOS, trackpad pressure on macOS) |
| 6 | winit pen input | PARTLY: issue #99 closed, API exists only in 0.31 betas, not in stable 0.30 |
| 7 | wgpu on Metal, Vulkan, DX12, WebGPU, WebGL2 | CONFIRMED (plus native OpenGL/GLES) |
| 8 | "wgpu ~4x behind wgpu-hal in a draw-call stress test" | PARTLY (4x on one machine, 3x and 3.3x on others; 2022 numbers) |
| 9 | Dioxus Native experimental; desktop uses wry webview | CONFIRMED in substance (wording: "work in progress"/"beta"; 0.8 still alpha) |
| 10 | Tauri uses the system webview | CONFIRMED |
| 11 | Slint iOS and Makepad iOS; stylus support | Slint iOS: CONFIRMED (no longer preview, 1.19); Makepad iOS: CONFIRMED; stylus: none in either |
| 12 | Safari WebGPU since Safari 26 / iOS 26 | CONFIRMED |
| 13 | UniFFI Swift bindings; "Swift->Rust call < 1 us" | Swift: CONFIRMED; <1 us: UNVERIFIED for Swift |
| 14 | UITouch force, altitudeAngle, azimuthAngle, coalescedTouches, predictedTouches, estimatedProperties | PARTLY (coalesced/predicted are on `UIEvent`, not `UITouch`) |

---

## 1. Discord's new Rust client uses GPUI

**Verdict: CONFIRMED** for "GPUI, not Tauri" and "not released". Two corrections: the GamingOnLinux article is dated **16 Nov 2026**, not 4 Nov (4 Nov is the date of the CTO's post), and as of that post the client was **not yet in user testing** ("hope to get it into testing with users soon").

Primary source: Discord CTO/co-founder Stanislav Vishnevskiy on X, https://x.com/svishnevskiy/status/2118081920194203799, created 2026-11-04T20:44:16Z (fetched via the X syndication/fxtwitter API):

> "We've been early adopters of Rust since 2018 and a lot of our infra, voice tech, and even some of the current client is already Rust, the holy grail was getting the whole client there. That means Electron goes away, and so does React Native, mobile keeps native UI but shares app code with desktop via Rust. We hope to get it into testing with users soon™. (And it's not Tauri, it's GPUI, so good guess everyone.)"

Follow-up, https://x.com/svishnevskiy/status/2121671429402005624 (2026-11-14): "The new Rust client's architecture allows us to bring more feature parity across platforms. Linux will now have overlay support ..."

Secondary: https://www.gamingonlinux.com/2026/11/discords-upcoming-new-rust-client-will-bring-some-missing-features-to-linux/ ("16 Nov 2026"), quotes both posts. No Discord blog post about the Rust client was found (discord.com/blog checked; the 13 Nov Discord Linux blog post covered by GOL is about the updater, Wayland and per-app audio, not the rewrite).

Note for the plan: Discord keeps **native UI on mobile** and shares only app code via Rust, the same split oxnote plans (SwiftUI shell on iPad).

## 2. GPUI as a standalone crate; platforms and backends

**Verdict: PARTLY.**

crates.io (`https://crates.io/api/v1/crates/gpui`): `gpui` max version **0.2.2, published 2025-10-22** (0.2.0 on 2025-10-09). Nothing newer on crates.io, although Zed main's `crates/gpui/Cargo.toml` still says `version = "0.2.2"`, `publish = true`. The platform code has since been split out of `gpui` into `gpui_platform`, `gpui_macos`, `gpui_windows`, `gpui_linux`, `gpui_wgpu`, `gpui_web`, `gpui_ios`, `gpui_apple` (PR #49277 "gpui: Extract gpui_platform out of gpui", Feb 2026), and **none of those are on crates.io** (`crate gpui_platform does not exist`, same for the others). The current README tells you to add `gpui` and `gpui_platform` and start with `gpui_platform::application()`. So standalone use today means a **git dependency on zed** (or a third-party snapshot: `gpui-pre` 0.3.15, 2026-11-30, published by `huacnlee`, described as "gpui-pre snapshot of zed@a36d485"). README: "GPUI is still in active development ... still pre-1.0. There will often be breaking changes between versions."

Backends in the current tree:

| Platform | Crate | Renderer (evidence) |
|---|---|---|
| macOS | `gpui_macos` + `gpui_apple` | Metal (`gpui_apple/src/metal_renderer.rs`, `shaders.metal`; README: "On macOS, GPUI uses Metal for rendering") |
| Windows | `gpui_windows` | **Direct3D 11** (`directx_renderer.rs`, `directx_devices.rs` uses `D3D11CreateDevice`, `ID3D11Device`; `shaders.hlsl`), DirectWrite for text |
| Linux / FreeBSD | `gpui_linux` (features `wayland`, `x11`) | **wgpu** via `gpui_wgpu` (Vulkan, GLES enabled). Blade was removed: PR #46758 "gpui: Remove blade, reimplement linux renderer with wgpu", merged 2026-02-13 |
| iOS | `gpui_ios` | Metal via shared `gpui_apple` renderer (`CAMetalLayer`) |
| Web (wasm32) | `gpui_web` | wgpu: WebGPU preferred, WebGL2 fallback |

The crates.io 0.2.2 release still has the old layout: its dependencies list `blade-graphics ^0.7.0` for `cfg(any(target_os = "linux", target_os = "freebsd"))`, `metal ^0.29` for macOS, `windows ^0.61` for Windows.

## 3. GPUI has no web/WASM target

**Verdict: REFUTED.** Zed main has `crates/gpui_web` ("Implements a basic web platform for the wasm32-unknown-unknown target for gpui", PR #50228 "GPUI on the web", merged 2026-02-26). Module doc in `crates/gpui_web/src/gpui_web.rs`:

> "GPUI's browser platform uses one document-owned canvas and supports one top-level window. Browser WebGPU is preferred by default, with an automatic WebGL2 fallback. Applications can force either backend with `WebBackendPreference`."

`gpui_platform` exposes `application_with_web_backend`, `single_threaded_web()` and `web_init()` under `cfg(target_family = "wasm")`; its `multithreaded` feature (default) "needs a nightly toolchain and a cross-origin-isolated page. Off, gpui_web builds on stable." Not published on crates.io. Pen data on web: `gpui_web/src/events.rs` reads `PointerEvent.pointerType` only to separate touch, and sets `force: None` on every touch event; no pressure/tilt.

## 4. `gpui-mobile`

**Verdict: CONFIRMED** that it runs GPUI on iOS and Android; early and without Pencil data.

- crates.io: `gpui-mobile` **0.1.0, published 2026-03-03**, the only release. Repo https://github.com/itsbalamurali/gpui-mobile (578 stars, last push 2026-11-30, not archived), description "Mobile platform support for GPUI — iOS (wgpu/Metal) and Android (wgpu/Vulkan)".
- README: "Implements the `gpui::Platform` trait for mobile targets"; iOS "Metal via wgpu", CoreText; Android "Vulkan/GL via wgpu", cosmic-text; iOS 13.0+, Android API 26+ arm64 (armv7/x86_64 "Untested").
- Builds against `gpui = { package = "gpui-pre", version = "=0.3.12" }`, i.e. the third-party snapshot, not official `gpui`.
- Maturity: `TODO.md` lists open basics (API UX, assistive technologies, navigation, assets).
- Pencil: none. Every touch event is built with `force: None` (`src/ios/window.rs:995`, `src/android/window.rs:1590`); no `altitude`/`azimuth`/`UITouchType` anywhere.

New since the plan was written: Zed main has its own **`gpui_ios`** crate ("gpui_ios: Add iOS platform backend", PR #63068, 2026-10-14): UIKit, CoreText, Metal, "raw touch delivery". Not on crates.io.

## 5. GPUI pen/stylus input

**Verdict: REFUTED** (no pen pressure/tilt API). Search of `crates/gpui*` for pressure/tilt/altitude/azimuth/pencil/stylus:

- `MousePressureEvent { pressure: f32, stage, .. }` (`gpui/src/interactive.rs`) is fed only by macOS `NSEventType::Pressure` (`gpui_macos/src/events.rs:203`): Force Touch trackpad pressure, not a pen.
- New `TouchEvent { id, phase, position, predicted_position: Option<..>, force: Option<f32> }`, doc: "Normalized touch force in `0.0..=1.0`, if the hardware reports it." `TouchId` doc mentions "finger or stylus contact", but there is **no pointer kind, no tilt, no altitude/azimuth**.
- Only `gpui_ios` fills `force` (`touch.force() / touch.maximumPossibleForce()`); `gpui_web` always `None`; Windows only checks `PT_TOUCHPAD` in `direct_manipulation.rs`. `gpui_ios` also sets `predicted_position: None` and **deliberately drops coalesced touches**: "Replaying UIKit's historical coalesced samples here would make them appear simultaneous and distort fling velocity." (`gpui_ios/src/ios/window.rs:528`).
- Dispatch doc: "Dispatch contract (core implementation pending)".

## 6. winit pen input

**Verdict: PARTLY.** The API exists, but only in **0.31 pre-releases**.

- Issue #99 "Pen/Tablet Input Support": **closed (completed) 2025-10-07** by commit f046e77 / PR #4318 "winit-core:winit: add tablet input support": "The API is integrated into the `WindowEvent::Pointer*` API and is present in form of `TabletTool` variant on corresponding data entries. For now implemented for Web, Windows, and with limitations for Wayland."
- Releases: latest stable **v0.30.13 (2026-03-02)**, which predates the API; latest pre-release **v0.31.0-beta.4 (2026-10-24)**. crates.io `max_stable_version` 0.30.13.
- API (`winit-core/src/event.rs`): `PointerKind::TabletTool(TabletToolKind)` (Pen, Eraser, Pencil, ...), `TabletToolData { force: Option<Force>, tangential_force, twist, tilt: Option<TabletToolTilt>, angle: Option<TabletToolAngle> }`; `TabletToolAngle { altitude, azimuth }` in radians.
- Backends with `TabletTool` in the source tree: win32 (pointer API, tilt from `POINTER_PEN_INFO`), web (PointerEvent incl. `altitudeAngle`), Wayland (`wp_tablet_input_v2`), **uikit**. Not in X11 (X11 pens are recognised but not reported as tablet tools) and not in AppKit (macOS only gets trackpad `pressureChangeWithEvent`).
- iOS Apple Pencil: v0.31 changelog, section 0.31.0-beta.3: "On iOS, add Apple Pencil support with force, altitude, and azimuth data." `winit-uikit/src/view.rs` checks `UITouchType::Pencil`, uses `touch.force()`/`maximumPossibleForce()` and `altitudeAngle()` / `azimuthAngleInView`. Present in the v0.31.0-beta.4 tag. No coalesced/predicted touches found.

## 7. wgpu backends

**Verdict: CONFIRMED.** crates.io `wgpu` **30.0.2 (2026-11-12)**. README (trunk): "`wgpu` is a cross-platform, safe, pure-Rust graphics API. It runs natively on Vulkan, Metal, D3D12, and OpenGL; and on top of WebGL2 and WebGPU on wasm." Backend table: Metal native on Apple, Vulkan on Windows/Linux/Android (MoltenVK on Apple), DX12 on Windows, OpenGL (GL 3.3+ / GL ES 3.0+ / WebGL2), WebGPU on the web.

## 8. "wgpu ~4x behind wgpu-hal"

**Verdict: PARTLY.** Source: `blade-graphics/etc/performance.md` (identical in blade-graphics 0.8.3 crate and kvark/blade master; numbers last updated 2022-12-03 / 2023-01-17, i.e. wgpu of that era). What is measured: "Testing is done on "bunnymark" example, which is ported from wgpu. Since every draw call is dynamic in Blade, this benchmark is the worst case of the usage." The number is the bunny count at which each starts to slow down. Exact figures:

- MacBook Pro 2016, Intel Iris Graphics 550, Metal: "Blade starts to slow down after about 23K bunnies", "wgpu-hal starts at 60K bunnies", "wgpu starts at 15K bunnies" (hal/wgpu = **4.0x**).
- Thinkpad T495s, Ryzen 3500U, Windows/Vulkan: Blade ~18K, "wgpu-hal starts at 60K bunnies", "wgpu starts at 20K bunnies" (**3.0x**).
- Thinkpad Z13 gen1, Ryzen 6850U, Windows/Vulkan: Blade ~50K, "wgpu-hal starts at 50K bunnies (also GPU-limited)", "wgpu starts at around 15K bunnies" (**3.3x**, hal GPU-bound).
- Conclusion: "Blade performance in the worst case scenario is on par with wgpu (but still far from wgpu-hal)."

Correct phrasing: "3-4x fewer dynamic draw calls before slowdown than wgpu-hal in blade's bunnymark (2022, wgpu ~0.14 era, three laptops)". It says nothing about current wgpu (30.x), and a stroke renderer that batches strokes into few draw calls will not be in this regime.

## 9. Dioxus Native and desktop webview

**Verdict: CONFIRMED in substance.**

- Releases: latest stable **v0.7.11 (2026-11-27)**; 0.8 is **not released**, latest is **v0.8.0-alpha.4 (2026-11-27)**.
- v0.7.0 notes (2025-10-31): "We're extremely excited to announce the first-ever version of *Dioxus Native*: our new renderer that paints Dioxus apps entirely on the GPU with WGPU." and "Bear in mind that Blitz is still considered a "work in progress." We have not focused on performance". The word "experimental" does not appear; "work in progress" is the official wording.
- 0.8 alphas: alpha.0 "a huge quality upgrade to dioxus-native"; alpha.4 moves Native to Blitz `0.3.0-beta.6` and adds pointer capture and "native-dom: give pen pointers their own pointer ID" (#6125). Blitz README: "Blitz is currently in a **beta** state ... usable for making apps if you are an early adopter and willing to live on the bleeding edge."
- Desktop: `dioxus-desktop` description "WebView renderer for Dioxus", depends on `wry ^0.53.5`. Docs (https://dioxuslabs.com/learn/0.7/guides/platforms/desktop): "Apps built with Dioxus desktop use the system WebView to render the page." and "Dioxus desktop is built on top of wry". `dioxus` has both `dioxus-desktop` and `dioxus-native` as optional deps.

## 10. Tauri uses a system webview

**Verdict: CONFIRMED.** https://v2.tauri.app/concept/architecture/: Tauri apps "use the OS's webview" and Tauri "directly uses WRY and TAO". https://v2.tauri.app/reference/webview-versions/: "Tauri uses WebView2 which is based on Microsoft Edge and therefore Chromium", "Tauri uses the system Android WebView", "Tauri uses WebKit on macOS (through WKWebView) and Linux (through webkit2gtk)". Current `tauri` 2.13.0.

## 11. Slint and Makepad on iOS; stylus

**Slint iOS: CONFIRMED, and further along than "preview".** The URL in the plan (`.../guide/platforms/ios`) returns a 404 page; the guide is now at https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/ios/ (HTTP 200). Source `docs/astro/src/content/docs/guide/platforms/mobile/ios.mdx`: "Slint applications written in Rust or C++ can be cross-compiled to iOS and run on iPhones, iPads, and their respective simulators. This is implemented through the Winit backend and the Skia Renderer." No "tech preview" wording. CHANGELOG: "Added iOS support." under **[1.19.0] - 2026-11-16** (current 1.19.1); 1.18.x already had iOS fixes (Metal, 120 Hz ProMotion). Stylus: no pressure/pencil/tilt handling in `internal/backends` or `internal/core`.

**Makepad iOS: CONFIRMED.** README: "cargo makepad apple ios install-toolchain"; UIKit backend in `platform/hal/src/backend/apple/uikit`. Stylus: it reads `touch.force` into `TouchPoint.force` (`uikit/window.rs:286-300`), but has no Pencil type, altitude or azimuth. Latest crates.io `makepad-widgets` 1.0.0 is from 2025-05; main has moved far beyond it.

## 12. Safari WebGPU since Safari 26

**Verdict: CONFIRMED.** https://webkit.org/blog/17333/webkit-features-in-safari-26-0/ (Sep 15, 2025): "WebKit for Safari 26.0 adds support for WebGPU." and "in Safari 26.0 for iOS 26, iPadOS 26, macOS 26 and visionOS 26"; "WebGPU supersedes WebGL on macOS, iOS, iPadOS, and visionOS".

## 13. UniFFI Swift bindings; FFI call cost

**Swift bindings: CONFIRMED.** `uniffi` 0.33.0 (2026-11-25). README: "UniFFI comes with support for **Kotlin**, **Swift**, **Python** and **Ruby**", used "from both Kotlin (for Android apps) and Swift (for iOS apps)".

**"< 1 microsecond per Swift->Rust call": UNVERIFIED.** UniFFI ships a benchmark harness (`fixtures/benchmarks`, `cargo uniffi-bench`, with Swift bindings in `benches/bindings/run_benchmarks.swift`) but publishes no Swift numbers in the repo or in the issues found. The only published numbers are Kotlin (JNA), in PR #3056 (merged 2026-11-09, Apple M4 Max): "call-only 1.98 µs -> 64 ns", "primitives 2.35 µs -> 72 ns", but "records 16.33 µs -> 4.85 µs", "strings 13.85 µs -> 4.56 µs", "vec-records 25.41 µs -> 20.92 µs", with the note "records, enums, strings and collections still cost microseconds per call. They cross as `RustBuffer` ...". These show that the cost depends heavily on argument types (serialized `RustBuffer` for records/strings/collections), not that Swift is slow. A plain `extern "C"` call from Swift is an ordinary C function call with no marshalling. Measure on device before relying on per-sample FFI calls.

## 14. Apple Pencil APIs

**Verdict: PARTLY.** From Apple's documentation JSON for `UITouch` (https://developer.apple.com/documentation/uikit/uitouch): `force`, `maximumPossibleForce`, `altitudeAngle` ("The altitude (in radians) of the stylus."), `azimuthAngle(in:)`, `azimuthUnitVector(in:)`, `estimatedProperties`, `estimatedPropertiesExpectingUpdates`, `preciseLocation(in:)`, `type`, `rollAngle` ("current barrel-roll angle of Apple Pencil", iOS/iPadOS 17.5+). **`coalescedTouches(for:)` and `predictedTouches(for:)` are methods on `UIEvent`**, not `UITouch` (https://developer.apple.com/documentation/uikit/uievent). Also `estimatedPropertiesExpectingUpdates` goes with `UIResponder.touchesEstimatedPropertiesUpdated(_:)` for late force/angle values.

---

## Implications

- **GPUI web is no longer a gap.** `gpui_web` (WebGPU with WebGL2 fallback) exists in Zed main. The plan's "WASM web shell separate from GPUI" reasoning should be revisited; but it is basic (one canvas, one window, threads need nightly + cross-origin isolation) and it reports no pen pressure, so oxnote's own wgpu canvas crate is still the right place for ink.
- **Depend on Zed by git, pinned to a commit.** crates.io `gpui` 0.2.2 is from Oct 2025 and predates `gpui_platform` and the wgpu Linux renderer. Budget for breaking changes (pre-1.0, README warns).
- **GPUI desktop backends differ from oxnote's canvas:** Metal on macOS, D3D11 on Windows, wgpu only on Linux/web. Embedding a wgpu canvas inside a GPUI window on macOS/Windows means sharing a surface across two GPU APIs or using a separate child surface; prototype this early.
- **Pen input will not come from GPUI.** GPUI has only normalized touch force (iOS) and trackpad pressure (macOS), no tilt/azimuth, and `gpui_ios` throws away coalesced samples. For desktop pen input plan a native hook (Windows pointer API `POINTER_PEN_INFO`, macOS `NSEvent` tablet events, Wayland `tablet-v2`) or winit 0.31 (beta only; has Win32, Wayland, web, iOS but not macOS/X11).
- **Keep the iPad shell native (SwiftUI/UIKit).** Neither gpui-mobile, gpui_ios, Slint nor Makepad delivers altitude/azimuth/coalesced/predicted touches. Discord made the same choice (native mobile UI, shared Rust core).
- **Feed the FFI in batches.** Pass coalesced Pencil samples per frame as a flat `#[repr(C)]` array through a plain `extern "C"` function (or UniFFI `bytes`), not one UniFFI call per sample with record types. Benchmark Swift->Rust on device; the "< 1 µs" figure is unproven.
- **Fix the Apple API names in the plan:** `coalescedTouches(for:)` / `predictedTouches(for:)` are on `UIEvent`; add `rollAngle` (Pencil Pro, iPadOS 17.5+) and `estimatedPropertiesExpectingUpdates`.
- **Drop or qualify the "wgpu 4x slower" argument.** It is a 2022 dynamic-draw-call worst case on old laptops (3-4x), irrelevant to a batched stroke renderer on wgpu 30.
- **Web path:** Safari 26 / iPadOS 26 have WebGPU, so a wgpu-on-WebGPU web build covers iPad Safari too; keep the WebGL2 fallback for older devices.
- Fix the Discord citation date (CTO post 2026-11-04; GOL article 2026-11-16) and the Slint docs URL (`/guide/platforms/mobile/ios/`).
