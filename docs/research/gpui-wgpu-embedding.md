# Embedding the wgpu canvas in a GPUI window on Windows (M3 spike)

Question: can oxnote's own wgpu canvas live inside a GPUI desktop window on Windows, with low enough latency for ink? GPUI renders with Direct3D 11 on Windows (`gpui_windows`), the canvas uses wgpu.

Spike code: `spikes/gpui-wgpu/` (own cargo project, excluded from the workspace). Measured 2026-12-04 on a Windows 11 laptop with an Intel Iris Xe iGPU (i7-1260P), 1920x1080 panel at 60 Hz, display scaling 125 %, wgpu 30.0.2, winit 0.31.0-beta.4, Zed pinned at `2b74b9c8a9a1914da98688b66b24541c4cf4f182` (main, 2026-12-04; builds on stable 1.100). Zed file pointers below are at that commit.

## Verdict

| Approach | Works | Ink latency (e2e p50 / p95) | GPUI popups over the canvas | Pen pressure/tilt |
|---|---|---|---|---|
| Baseline: winit + wgpu, no GPUI | yes | 20 / 31 ms (Mailbox) | n/a | yes (`TabletTool`) |
| A: child HWND + own wgpu surface | yes (DX12); Vulkan hangs | 25 / 46 ms (Mailbox, GPUI-paced), **20 / 30 ms** (Mailbox, render on input) | hidden (airspace); fixable for rectangles with `SetWindowRgn` | yes (`WM_POINTER` in the child) |
| B: offscreen render, CPU readback, GPUI image | yes | 34 / 49 ms | yes, fully | no (GPUI sees promoted mouse events) |
| C: shared D3D11 texture drawn by GPUI | not possible without patching GPUI | (would be GPUI-paced like B, minus the readback) | yes | no |

**Recommendation for M3:** ship the canvas as **approach A** (child HWND, DX12, Mailbox, render from the child's own pointer handler), take pen input from `WM_POINTER` in the child, and cut GPUI overlays out of the child with a window region. It matches the no-GPUI baseline latency. Keep **B** as the simple path for non-ink views (thumbnails, previews) and as a fallback. Plan an upstream Zed PR that ports `NativeView` to Windows with DirectComposition (details under C): it removes the airspace limits while keeping A's independent present, and wgpu can already target a DComp visual.

## Method

- Canvas (`src/canvas.rs`): one instanced quad per line segment, 20 000 pre-seeded handwriting segments, plus a rotating 64-spoke pattern and a sweeping bar, all re-uploaded every frame (worst case). Input appends red segments.
- `gpui_canvas` binary: GPUI window with a toolbar (button, button with tooltip), a popup (`deferred(anchored(..))`) and an absolutely positioned element both overlapping the canvas; `SPIKE_MODE=child|readback` picks A or B. `winit_baseline`: same canvas in a plain winit window.
- In-app metrics (`src/stats.rs`, after 1.5 s warm-up): frame interval, CPU frame time split into acquire / encode+submit / present call, GPU pass time from timestamp queries (`SPIKE_GPU_TIME=1`), input event arrival to present call (A, baseline) or to end of the canvas paint (B).
- **End-to-end latency** (`latency` binary): injects a pointer move to a fresh spot (`SendInput` mouse drag, or a synthetic pen via `InjectSyntheticPointerInput` with pressure 700/1024 and tilt 25/-15), then watches the desktop with Windows.Graphics.Capture until that pixel turns ink-red. Latency = the capture frame's `SystemRelativeTime` (DWM composition time, QPC clock) minus the QPC right before injection. Scan-out to the panel (0 to 16.7 ms more) is not included; all approaches are measured the same way, so the comparison holds. 88 samples per run, random 20 to 40 ms pauses decorrelate from vsync. (DXGI Desktop Duplication returned `E_ACCESSDENIED` in the sandboxed shell, hence WGC.)
- Injection only goes to a spike window (`src/guard.rs` checks the top-level window under the point).

Run: `cargo build --release` in `spikes/gpui-wgpu`, then e.g. `SPIKE_MODE=child SPIKE_PRESENT=mailbox SPIKE_SECONDS=14 target/release/gpui_canvas.exe` and, while it runs, `target/release/latency.exe mouse <x> <y> <w> <h> 100` with the canvas rectangle in physical screen pixels. Env: `SPIKE_PRESENT=fifo|mailbox|immediate`, `SPIKE_FRAME_LATENCY`, `SPIKE_RENDER_ON_INPUT`, `SPIKE_CHILD_INPUT=own|transparent|forward`, `SPIKE_CUTOUT`, `SPIKE_POPUP`, `SPIKE_READBACK_SIZE=1920x1080`, `SPIKE_SEED_SEGMENTS`, `WGPU_BACKEND=dx12|vulkan`.

## How GPUI presents on Windows (why the approaches behave as they do)

- One D3D11 device; the window gets `WS_EX_NOREDIRECTIONBITMAP` (`crates/gpui_windows/src/window.rs:518`) and a composition swap chain (`DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL`, premultiplied alpha, `directx_renderer.rs:1355-1372`) set as content of a DirectComposition visual. The DComp target is created with `CreateTargetForHwnd(hwnd, false)` (`directx_renderer.rs:1040`): **not topmost, so child HWNDs are composed above all GPUI content**.
- Frames are paced by a vsync thread that waits on `DwmFlush` (`vsync.rs`), then GPUI paints and calls `Present(0, 0)` (`directx_renderer.rs:270`). Anything drawn inside GPUI's frame inherits this pacing (16.67 ms, about two frames from input to DWM).
- No external-content hook: `draw_surfaces` is an empty function (`directx_renderer.rs:845`), `PrimitiveBatch::NativeViews` is ignored (`directx_renderer.rs:442`), `Window::paint_surface` exists only for macOS/iOS (`crates/gpui/src/window.rs:5961`), and `PlatformWindow::attach_native_view` returns `None` by default (`crates/gpui/src/platform.rs:1385`); `NativeView` docs: "Only macOS shows native views so far" (`crates/gpui/src/window/native_view.rs`).
- Input: GPUI handles `WM_MOUSEMOVE` and friends (`events.rs:112`), no `WM_POINTER*`; pen contacts reach it only as promoted mouse messages (no pressure, no tilt). It exposes its HWND through `raw_window_handle::HasWindowHandle` (`window.rs:603`, `crates/gpui/src/window.rs:8533`).

## Baseline: winit 0.31 beta + wgpu (no GPUI)

| Config (DX12) | e2e p50 / p95 / max | Notes |
|---|---|---|
| Fifo, frame latency 2, render every frame | 74.2 / 92.3 / 97.3 | queue fills: acquire blocks ~16 ms, input waits for 3-4 frames |
| Fifo, frame latency 1 | 56.2 / 64.5 / 79.8 | |
| Mailbox | 21.2 / 33.7 / 51.1 | ~800 fps loop, CPU frame 1.1 ms |
| Immediate | 19.9 / 31.1 / 294.6 | one outlier |
| Mailbox, render on input | 20.0 / 30.7 / 48.3 | |
| Mailbox, synthetic pen | 19.5 / 32.7 / 49.0 | repeat: 19.7 / 31.8 |
| Vulkan, Fifo | aborted | ~31 ms frames, window marked "not responding"; Mailbox not offered (`[Immediate, Fifo]`) |

Pen: the synthetic pen arrives as `PointerSource::TabletTool { kind: Pen, data }` with `force: Some(Normalized(0.6836))` (= 700/1024) and `tilt: Some(TabletToolTilt { x: 25, y: -15 })`, `twist: Some(0)`, on every in-contact move (100 of 100 after warm-up). The laptop has a HID pen digitizer and touchscreen, but only synthetic input was used (reproducible); a real pen adds digitizer latency and coalesced history samples (`GetPointerPenInfoHistory` returned 1 sample per message for synthetic input).

DX12 offers `[Mailbox, Fifo, Immediate]`, formats `Bgra8Unorm(Srgb)`, `Rgba8Unorm(Srgb)`, `Rgb10a2Unorm`, `Rgba16Float`, alpha `[Opaque]`. GPU pass for the canvas (1375x825 px): 0.57 ms with 20k segments, 3.8 ms with 200k.

## A: child HWND with its own wgpu surface

Code: `src/child.rs`, `src/bin/gpui_canvas.rs` (`Mode::Child`). A `WS_CHILD | WS_CLIPSIBLINGS` window parented to GPUI's HWND, created on GPUI's thread (GPUI's message loop pumps it), positioned in physical pixels at the canvas element's bounds during GPUI's paint, wgpu surface from the raw HWND.

**Works (DX12).** CPU frame 1.4 to 1.8 ms, present call 0.17 ms, frame interval locked to 16.67 ms when rendered from GPUI's paint.

| Config | e2e p50 / p95 / max |
|---|---|
| Fifo, latency 2, rendered in GPUI paint | 56.2 / 65.5 / 72.7 (rerun 39.9 / 49.5, 8 misses) |
| Fifo, latency 1 | 41.0 / 51.1 / 70.3 |
| Mailbox | 25.1 / 45.6 / 48.7 (rerun 24.1 / 46.3) |
| Immediate | 24.4 / 45.4 / 47.9 |
| **Mailbox, render in the child's input handler** | **20.1 / 29.9 / 34.1** |
| Mailbox, synthetic pen, GPUI-paced | 27.3 / 46.4 / 64.2 |
| Vulkan | aborted: GPUI thread blocks (33 ms frames), window goes "not responding"; needs `Win32WindowHandle::hinstance` set or surface creation fails |

- **Airspace: confirmed.** The child covers GPUI's popup and the overlapping element completely (the DComp target is not topmost, see above). **Workaround tested:** record the bounds of GPUI elements painted over the canvas (a zero-cost `canvas()` probe inside them) and exclude them from the child with `SetWindowRgn` each frame (`Child::cut_out`). Popup and overlay then show correctly. Limits: rectangles only (rounded corners and shadows over the canvas are lost), nothing translucent over the canvas, one frame of lag when an overlay appears, every overlay type needs a probe (GPUI tooltips have none).
- **Input routing.** `own`: the child gets all mouse and pen messages (`WM_POINTER*` with `GetPointerPenInfo`: pressure 700, tilt 25/-15 as injected); GPUI sees nothing over the canvas. `transparent` (`WM_NCHITTEST` -> `HTTRANSPARENT`): input falls through to GPUI, which can drive the canvas (98 of 98 events), but pen data is then lost unless GPUI's HWND is subclassed for `WM_POINTER`. `forward` (child re-posts mouse messages to the parent): breaks after button-down because GPUI captures the mouse and the child stops receiving moves (31 vs 101 events). Use `own` for ink, decide per gesture which side owns it.
- **Resize:** 100 programmatic `MoveWindow` steps in 4 s: the child stays aligned (it is moved inside GPUI's paint for the same frame), one surface reconfigure per step, frame interval p95 27 ms while resizing.
- **DPI:** at 125 % scaling GPUI reports scale 1.25 and the physical-pixel placement lines up. A 150 % setting and moving between monitors with different DPI were not tested (single display; changing system scaling was out of scope).
- **Teardown order matters.** When GPUI quit with the child's wgpu surface still alive, several processes hung in termination (one thread, unkillable, exe locked; seen with DX12 and Vulkan). Dropping the wgpu surface and device, then `DestroyWindow` on the child, then `cx.quit()` fixed it (`impl Drop for Child`).
- Keyboard focus: not tested; a focused child takes keys from GPUI, so the canvas should stay unfocusable or forward keys.

## B: offscreen render, CPU readback, GPUI image

Code: `src/gpu.rs` (`Readback`), `Mode::Readback`. wgpu renders into a `Bgra8Unorm` texture, `copy_texture_to_buffer`, blocking `map_async` + `poll(wait)`, rows copied into an `image::Frame`, wrapped in `gpui::RenderImage`, drawn with `Window::paint_image`, and last frame's image released with `Window::drop_image` (`crates/gpui/src/window.rs:5843`, `:5981`; without `drop_image` each frame's image would stay in GPUI's atlas).

**Works**, composes correctly with all GPUI UI (popup and overlay on top of the canvas). Frame interval stays at 16.67 ms.

| Size | readback total p50 / p95 | of which GPU wait + map | CPU row copy | `paint_image` (CPU side) | canvas paint total p50 / p95 |
|---|---|---|---|---|---|
| window (1375x825) | 3.9 / 4.3 ms | 2.7 ms | 0.4 ms | 0.7 ms | 4.6 / 5.0 ms |
| 1920x1080 | 5.5 / 5.8 ms | 3.8 ms | 0.8 ms | 1.2 ms | 6.7 / 7.2 ms |

e2e: 34.5 / 48.7 ms (mouse), 34.0 / 49.0 (rerun), 33.6 / 49.5 (synthetic pen); about one frame more than A with Mailbox, because the canvas is tied to GPUI's DwmFlush-paced frame and the readback blocks GPUI's thread for 4 to 7 ms per frame. GPUI then re-uploads the full frame (8 MB at 1080p) into its atlas texture each frame, which is not in the numbers above but kept the 60 Hz frame rate. Pen: GPUI delivers only mouse events (no pressure/tilt).

## C: shared texture (wgpu DX12 -> D3D11)

Not implemented: it needs a GPUI patch, which is not small.

- Exporting is feasible on the wgpu side (DX12 resource with a shared NT handle via `wgpu-hal`, opened with `ID3D11Device1::OpenSharedResource1`, keyed mutex or fence for sync), but GPUI on Windows has nowhere to draw it: `PaintSurface` exists in the scene, but `draw_surfaces` does nothing and `paint_surface` is macOS-only (`CVPixelBuffer`). A patch would add an external-texture sprite pipeline to `directx_renderer.rs` and a Windows `paint_surface`. The result would still be GPUI-paced (like B without the 4 to 7 ms readback).
- **Better upstream target: `NativeView` for Windows via DirectComposition.** GPUI already has the cross-platform contract (`crates/gpui/src/window/native_view.rs`: a platform view composited beneath GPUI content, shown where the element is painted, with hit testing and keyboard handoff); macOS implements it in `crates/gpui_macos/src/window/native_views.rs` (1656 lines) and punches holes in GPUI's frame with a `native_views` pipeline (`crates/gpui_apple/src/metal_renderer.rs:894`). On Windows the equivalent is a DComp visual added beneath GPUI's swap-chain visual in the existing tree (`DirectComposition` in `directx_renderer.rs:1037`), plus the same hole-punch pass in HLSL. wgpu can render straight into such a visual (`wgpu::SurfaceTargetUnsafe::CompositionVisual`, DX12, wgpu 30 `src/api/surface.rs:444`), so the canvas keeps its own Mailbox present (A's latency) with no airspace limits. Pen input would still need `WM_POINTER` from GPUI's HWND (subclass, or a GPUI pointer-event extension).

## Recommendation for M3

1. Build the M3 canvas host on **A**: child HWND, wgpu DX12, `PresentMode::Mailbox`, render directly from the child's `WM_POINTER` handler (plus a GPUI-driven redraw for animation/scroll), pen from `GetPointerPenInfo` (+ `GetPointerPenInfoHistory` for coalesced samples). Measured 20 ms p50 input to DWM present, identical to a plain winit window.
2. Overlays over the canvas: window-region cutouts for rectangular GPUI overlays; design canvas-adjacent UI (menus, pickers) so it does not need translucency or shadows over the canvas, or show it as GPUI popup windows (`WindowKind::PopUp`), which are separate top-level HWNDs above the child.
3. Do not use Vulkan for the canvas on Windows (Intel iGPU: UI thread blocks, no Mailbox, teardown hangs); DX12 only.
4. Tear down in order: wgpu surface and device, then the child HWND, then GPUI.
5. Use **B** where latency does not matter (page thumbnails, export previews) or as fallback on systems where the child HWND misbehaves.
6. Open a Zed discussion/PR for a Windows `NativeView` on DirectComposition; when it lands, move the canvas from the child HWND to a DComp visual and drop the cutout workaround. Keep the canvas behind oxnote's `GpuBackend` trait so the host can change without touching rendering.
7. Not yet verified: real pen hardware (digitizer latency, history sample counts), 150 % / mixed-DPI, keyboard focus handoff, multi-GPU laptops, 120 Hz panels.
