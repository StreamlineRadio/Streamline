# ADR 0004: Webview audit (SPK-05)

- Status: proposed
- Date: 2026-12-10
- Issue: #129
- Spike: `spikes/spk-05-webview/` (raw results in `results/`, tables via `scripts/summarize.sh`)

## Context

Tauri draws the UI in the OS webview: WebKitGTK on Linux, WebView2 on Windows, WKWebView on macOS. Plan section 3.9 lists the open questions. This spike measures four of them and collects the rest from the docs:

- meter rendering at 30 Hz with several meters;
- the memory cost of one extra webview window, to size pop-outs (SHL-13);
- dragging songs between windows (UIH-05);
- key capture for hotkeys, including Space and F-keys while a text field has focus (HK-04).

## How it was measured

- Tauri 2.13.0 (wry 0.58), release build, plain HTML/JS UI.
- Linux: WebKitGTK 2.54.3 on a 16-thread desktop with a discrete GPU on its proprietary driver. Every run was in a headless nested KWin 6.3 (virtual 1600x1000 output, 60 Hz, private session bus), never on the user's display. Both GDK backends (X11 through Xwayland, and native Wayland), with the DMABUF renderer on and off, and once with compositing off. WebGL reported hardware rendering in all runs.
- Meters: a Rust thread sends 30 Hz frames over a `tauri::ipc::Channel`. Each meter is stereo peak plus RMS (4 x f32). The page draws the newest frame on `requestAnimationFrame`. Three renderers: DOM (transforms on divs plus a dB readout), one canvas per meter, and one canvas for the whole bank. JSON and raw-byte payloads. 10 s per phase.
- CPU is the sum over the app process and its webview child processes, in percent of one core. Memory is PSS summed over the same process tree.
- Keys and drag and drop were driven with real XTEST input (xdotool), so they only cover the X11 backend.
- Other build jobs ran on the machine at the same time. Frame timing can be a little noisy; per-process CPU time is not affected much.
- Windows and macOS: a probe workflow on GitHub-hosted runners. **TODO:** the Windows job failed at the build step and the macOS job had not started by the deadline, so those rows are "from docs, not measured".

## Results

### Meters at 30 Hz (Linux, X11, DMABUF on)

| Meters | DOM | canvas per meter | one canvas |
|---|---|---|---|
| 8 | 15.0 % | 12.7 % | 13.9 % |
| 32 | 25.6 % | 16.6 % | 13.6 % |
| 64 | 40.7 % | 20.0 % | 19.9 % |
| 64, raw bytes | 36.7 % | 21.5 % | 21.1 % |

Total CPU, app plus webview. Of that, the app process (Channel delivery) is 4 to 5 %. In every phase: 0 missed frames, draw time p95 at most 2 ms, animation-frame interval p95 16 to 17 ms, no frame over 50 ms, delivery latency p99 under 2 ms.

The same on Wayland costs 5 to 10 points more, all of it in the app process (about 10 % instead of 4 %): 64 DOM meters 47.0 %, 64 one-canvas meters 29.8 %. Turning DMABUF off barely changes CPU (64 DOM 43.2 %, 64 one-canvas raw 18.3 %). Compositing off is no cheaper either (64 DOM 40.3 %).

Five windows at once (main with 32 DOM meters plus four pop-outs with 8 each, every window with its own Channel): 79 % on X11, 87 % on Wayland, still 0 missed frames.

Raw bytes save little: JSON parsing is not the cost, painting is.

**Main thread.** A sync Tauri command runs on the main thread, and the main thread also delivers Channel messages. A sync command that sleeps 250 ms every 2 s pushed delivery latency p99 from under 2 ms to 240 ms (X11) and 220 ms (Wayland). The first version of the spike sampled process stats in a sync command and showed the same 300 ms stalls in every window.

### Memory per window (Linux, PSS)

| Variant | 1 window | + each extra window | 5 windows | after closing 4 |
|---|---|---|---|---|
| X11, DMABUF on | 358 MiB | ~84 MiB | 693 MiB | 381 MiB |
| Wayland, DMABUF on | 342 MiB | ~83 MiB | 672 MiB | 336 MiB |
| X11, DMABUF off | 210 MiB | ~50 MiB | 410 MiB | 218 MiB |
| Wayland, DMABUF off | 244 MiB | ~43 MiB | 416 MiB | 252 MiB |
| X11, compositing off | 401 MiB | ~124 MiB | 897 MiB | 427 MiB |

"1 window" is after the meter phases; idle at start it was 247 to 254 MiB with DMABUF on. Every window gets its own `WebKitWebProcess`; the network process is shared. The app process stays at 80 to 100 MiB. Closing a window gives its memory back. A pop-out takes 260 to 340 ms from `open` to its first drawn meter frame.

- Windows (WebView2): **TODO**, not measured. From docs: windows in one app share the browser and GPU processes, each window adds renderer memory.
- macOS (WKWebView): **TODO**, not measured. From docs: each `WKWebView` gets its own WebContent process.

### Drag and drop (UIH-05)

Measured on Linux (X11): an HTML5 drag of a song row works inside a window and from the main window into a pop-out. The drop target receives the custom type `application/x-streamline-song` and `text/plain`, and `dragend` reports `copy`. This works with Tauri's native drag-drop handler on and off.

Limits, from the docs:

- Windows: Tauri's native handler replaces WebView2's, so HTML5 drag and drop only works with the handler off (`disable_drag_drop_handler()` / `dragDropEnabled: false`). With it off, files dropped from Explorer arrive as `File` objects without paths. The spec wants songs dropped from the file manager, so on Windows one webview can't have both without more work.
- macOS: HTML5 drag and drop works with the native handler on.
- Wayland: not tested (xdotool can't drive it). There is no global cursor position on Wayland, so a drag scheme that relies on it won't work there.
- **TODO:** check whether Tauri's native drag events fire for in-app (non-file) drags; the spike has no data on that yet.

### Key capture (HK-04)

Measured on Linux (X11), main window and pop-out alike:

- Space, F1 to F12, Ctrl+R, Ctrl+F and Ctrl+P all reach a capture-phase `keydown` listener, with the body or a text field focused. GTK takes none of them (there is no menu bar), and none has a default action: no reload, find bar or print dialog.
- In a text field, Space types a space, and F-keys arrive with the field as target. `preventDefault()` on F-keys in a text field does no harm.
- Space on a focused button clicks it. `preventDefault()` on that `keydown` stops the click.
- Tauri's global `event.listen()` also receives events emitted to another window's label. Per-window events need the window-scoped `getCurrentWebviewWindow().listen()`.

From the docs, not measured:

- WebView2 has browser accelerator keys (F5 and Ctrl+R reload, Ctrl+F find, Ctrl+P print, F7 caret browsing, F12 devtools). `WebviewWindowBuilder::browser_accelerator_keys(false)` turns them off.
- macOS: Cmd shortcuts go through the app menu first. Copy and paste in text fields need an Edit menu, which Tauri's default macOS menu has.

### Other platform notes

- **WebKitGTK:** Tauri 2 needs webkit2gtk 4.1 (libsoup 3). The DMABUF blank-window and "Error 71" bugs on some proprietary GPU drivers (tauri-apps/tauri#9394) did not show in the nested compositor, which does not composite on the GPU, so that is not proof they are gone. Turning DMABUF off cost no CPU here and saved about 35 MiB per window.
- **WebView2:** custom protocols are served as `http://<scheme>.localhost/` (so `streamline-media://` becomes `http://streamline-media.localhost/`), versus `<scheme>://localhost/` elsewhere. Build media URLs with one helper, like `convertFileSrc`. The runtime ships with Windows 10 (April 2018 or later) and 11. The installer default downloads the bootstrapper if the runtime is missing; `embedBootstrapper` adds about 1.8 MB.
- **WKWebView:** there is no WebDriver for WKWebView, so `tauri-driver` can't drive macOS; `@wdio/tauri-service` embeds a WebDriver server in the app instead. The webview needs neither a mic nor a JIT entitlement: the mic is opened by cpal in the app process (that needs `NSMicrophoneUsageDescription` and the audio-input entitlement), and the JIT entitlement is a WASM question (SPK-01).

### For PKG-06 (Linux dependencies)

- Runtime: `libwebkit2gtk-4.1-0` and `libgtk-3-0` (Debian/Ubuntu), `webkit2gtk4.1` (Fedora), `webkit2gtk-4.1` (Arch). Distros with only 4.0 are out.
- The UI plays no media, so no GStreamer plugin packages are needed beyond what the webkit package pulls in.
- No sandbox helper showed up: the process tree was the app, one network process and one web process per window.

## Decision

1. **Meters:** draw each module's meters on one canvas, from the newest Channel frame, on `requestAnimationFrame`, and only when a new frame arrived. 64 meters cost about 20 % of a core that way, against 41 % with DOM. Keep 30 Hz. JSON is fine; raw bytes are optional.
2. **Main thread:** every Tauri command is `async` (or `#[tauri::command(async)]`). Nothing slow runs on the main thread, because it delivers Channel messages to every window. Add a lint or review rule for it.
3. **Pop-outs (SHL-13):** budget about 85 MiB PSS per pop-out on Linux with DMABUF on, about 45 MiB with it off. No hard cap needed for a handful of windows.
4. **Song drag (UIH-05):** HTML5 drag and drop with a custom MIME type, between all windows, with the native handler off. File-manager drops on Windows need a separate answer; see open questions.
5. **Hotkeys (HK-01, HK-04):** one capture-phase `keydown` listener per window. F-keys are always captured; Space is captured unless a text field has focus, with `preventDefault()` so a focused button doesn't also fire. On Windows, call `browser_accelerator_keys(false)` on every window.
6. **Linux graphics:** do not ship `WEBKIT_DISABLE_DMABUF_RENDERER=1` for everyone; offer it as a setting, and consider it as the default only when the affected driver is detected.
7. **Events:** per-window events use the window-scoped `listen()`.

## Consequences

- SDK-02 and the module UI host get a canvas meter component, not a DOM one.
- CORE and plugin host code must not register sync commands.
- PKG-06 can take the dependency list above.
- AGT and CI: macOS end-to-end tests need the embedded WebDriver route.

## Open questions and TODO

- **TODO:** Windows and macOS numbers. The probe workflow is in place; the Windows build failed and needs a fix before a rerun.
- **TODO:** on Windows, how to get file paths from file-manager drops while HTML5 drag and drop stays on (the native handler, WebView2's `postMessageWithAdditionalObjects`, or a per-window choice).
- **TODO:** native Wayland key and drag tests need an input injector that KWin accepts.
- The DMABUF blank-window bug needs a check on a real session with the affected driver.
