# ADR 0004: Webview audit (SPK-05)

- Status: accepted
- Date: 2026-12-11
- Issue: #129 (SPK-05)
- Spike: [`spikes/spk-05-webview`](../../spikes/spk-05-webview) (raw results in `results/`, tables via `scripts/summarize.sh`)
- Feeds: SHL-13, UIH-05, HK-01, HK-04, SDK-11, PKG-06

## Context

Tauri draws the UI in the OS webview: WebKitGTK on Linux, WebView2 on Windows, WKWebView on macOS. Plan section 3.9 lists the open questions. This spike measures four of them:

- meter rendering at 30 Hz with several meters;
- the memory cost of one extra webview window, to size pop-outs (SHL-13);
- dragging songs between windows, and dropping files from the file manager (UIH-05);
- key capture for hotkeys, including Space and F-keys while a text field has focus (HK-04).

## How it was measured

- Tauri 2.13.0 (wry 0.58), release build, plain HTML/JS UI.
- Linux: WebKitGTK 2.54.3 on a 16-thread desktop with a discrete GPU on its proprietary driver. Every run was in a headless nested KWin 6.3 (virtual 1600x1000 output, 60 Hz, private session bus), never on the user's display. Both GDK backends (X11 through Xwayland, and native Wayland), with the DMABUF renderer on and off, and once with compositing off. WebGL reported hardware rendering in all runs.
- Windows (WebView2, Edge 158) and macOS (WKWebView): the bench on GitHub-hosted runners, through a throwaway probe workflow. These are shared VMs, so their numbers compare renderers on one platform, not platforms with each other. Memory there is RSS, which counts shared pages in every process, so it reads higher than the Linux PSS.
- Meters: a Rust thread sends 30 Hz frames over a `tauri::ipc::Channel`. Each meter is stereo peak plus RMS (4 x f32). The page draws the newest frame on `requestAnimationFrame`. Three renderers: DOM (transforms on divs plus a dB readout), one canvas per meter, and one canvas for the whole bank. JSON and raw-byte payloads. 10 s per phase.
- CPU is the sum over the app process and its webview child processes, in percent of one core.
- Keys and drags use real input. On X11 that is XTEST through xdotool. On native Wayland it is KWin's fake-input protocol (`spk05-wl-input`), with the nested KWin started with `KWIN_WAYLAND_NO_PERMISSION_CHECKS=1`. On Windows it is `SendInput` plus a real OLE drag of a shell data object, the same object Explorer drags (`spk05-input`). The Linux file-manager drops come from a small GTK window that offers the path as `text/uri-list`, as Dolphin and Nautilus do.
- Other build jobs ran on the Linux machine at the same time. Frame timing can be a little noisy; per-process CPU time is not affected much.
- macOS drag and drop was not driven in the spike. #833 did that later, on the macOS 15 and 26 runners, with synthesized mouse events: a small AppKit program as the source, and Finder itself.

## Results

### Meters at 30 Hz

Total CPU for 64 meters, app plus webview, in % of one core:

| Platform                 | DOM  | canvas per meter | one canvas | one canvas, raw bytes |
| ------------------------ | ---- | ---------------- | ---------- | --------------------- |
| Linux X11, DMABUF on     | 40.7 | 20.0             | 19.9       | 21.1                  |
| Linux Wayland, DMABUF on | 47.0 | 28.1             | 29.8       | 29.6                  |
| Windows (runner)         | 6.4  | 5.2              | 6.1        | 16.4                  |
| macOS (runner)           | 11.2 | 38.2             | 7.9        | 16.7                  |

- Linux: of the total, the app process (Channel delivery) is 4 to 5 % on X11 and about 10 % on Wayland. In every phase: 0 missed frames, draw time p95 at most 2 ms, animation-frame interval p95 16 to 17 ms, no frame over 50 ms, delivery latency p99 under 2 ms. Turning DMABUF off barely changes CPU (64 DOM 43.2 %). Compositing off is no cheaper (64 DOM 40.3 %).
- macOS: a canvas per meter is the worst case, and it already shows with 8 canvases: 2 frames over 50 ms and delivery latency p99 of 66.7 ms, against 0 and 2.7 ms for the same 8 meters on one canvas. At 64 meters it had 8 frames over 50 ms and latency p99 of 52 ms; with raw bytes 47 frames over 50 ms. One canvas for the bank stayed at 0 long frames.
- Windows: every renderer is cheap, but raw bytes cost more than JSON there (16 to 18 % against 5 to 6 %, latency p99 4 to 6 ms against under 2 ms). macOS shows the same.
- Five windows at once (main with 32 DOM meters plus four pop-outs with 8 each, every window with its own Channel): Linux 79 % (X11) and 87 % (Wayland), Windows 20 %, macOS 50 % with latency p99 36 ms. 0 missed frames everywhere.

Raw bytes save nothing on Linux and cost more on Windows and macOS. JSON parsing is not the cost, painting is.

**Main thread.** A sync Tauri command runs on the main thread, and the main thread also delivers Channel messages. A sync command that sleeps 250 ms every 2 s pushed delivery latency p99 from under 2 ms to 240 ms (Linux X11), 220 ms (Wayland), 230 ms (Windows) and 317 ms (macOS). The first version of the spike sampled process stats in a sync command and showed the same 300 ms stalls in every window.

### Memory per window

| Variant                          | 1 window | + each extra window | 5 windows | after closing 4 |
| -------------------------------- | -------- | ------------------- | --------- | --------------- |
| Linux X11, DMABUF on (PSS)       | 358 MiB  | ~84 MiB             | 693 MiB   | 381 MiB         |
| Linux Wayland, DMABUF on (PSS)   | 342 MiB  | ~83 MiB             | 672 MiB   | 336 MiB         |
| Linux X11, DMABUF off (PSS)      | 210 MiB  | ~50 MiB             | 410 MiB   | 218 MiB         |
| Linux Wayland, DMABUF off (PSS)  | 244 MiB  | ~43 MiB             | 416 MiB   | 252 MiB         |
| Linux X11, compositing off (PSS) | 401 MiB  | ~124 MiB            | 897 MiB   | 427 MiB         |
| Windows, WebView2 (RSS)          | 329 MiB  | ~84 MiB             | 666 MiB   | 334 MiB         |
| macOS, WKWebView (RSS)           | 261 MiB  | ~84 MiB             | 595 MiB   | 335 MiB         |

"1 window" is after the meter phases. Linux: every window gets its own `WebKitWebProcess`; the network process is shared; the app process stays at 80 to 100 MiB. Windows: windows share the browser, GPU and utility processes, each adds a renderer of 60 to 90 MiB. macOS: each window adds a WebContent process; from the third window a second network process showed up. Closing a window gives its memory back on Linux and Windows; on macOS the WebContent memory dropped from 407 to 146 MiB, not to the 102 MiB from before.

A pop-out takes 260 to 340 ms from `open` to its first drawn meter frame on Linux, 190 to 230 ms on Windows and 470 to 980 ms on macOS.

### Drag and drop (UIH-05)

Two kinds of drag: a song row dragged inside a window or into a pop-out, and a file or folder dropped from the file manager. Songs were dragged two ways: HTML5 drag and drop with a custom type (`application/x-streamline-song` plus `text/plain`), and plain pointer events, where a release outside the window goes to Rust, which looks up the window under the cursor. Each was run with Tauri's native drag-drop handler off (`disable_drag_drop_handler()`) and on.

Linux rows hold for X11 and native Wayland unless they say otherwise:

| Drag                            | Linux, handler off                         | Linux, handler on     | Windows, handler off             | Windows, handler on   |
| ------------------------------- | ------------------------------------------ | --------------------- | -------------------------------- | --------------------- |
| HTML5 song drag, same window    | works                                      | works                 | works                            | blocked               |
| HTML5 song drag, into a pop-out | works                                      | works                 | works                            | blocked               |
| Pointer drag, same window       | works                                      | works                 | works                            | works                 |
| Pointer drag, into a pop-out    | X11 works, Wayland drops in the wrong spot | same as off           | works                            | works                 |
| File-manager drop               | no path                                    | path in Tauri's event | path through the WebView2 bridge | path in Tauri's event |

- A working HTML5 song drop carries `application/x-streamline-song` and `text/plain`, and `dragend` reports `copy`. "Blocked" on Windows means the drag starts, no window sees `dragenter` or `drop`, and `dragend` reports `none`.
- File drops on Linux with the handler off reach the page as a `drop` with the type `text/uri-list`, but with no `File` objects and an empty URI list, so there is no path. With the handler on, Tauri sends `enter`, `over` and `drop` events with the full path (folders too) and a position that maps to the right drop zone, and the page's own `drop` doesn't fire. On Wayland the other window sometimes got a stray `enter` for the same drag; the `drop` still went to the window under the pointer.
- Pointer drags on Wayland: `cursor_position()` returns (0, 0) without an error, and Wayland doesn't tell a client where its windows are. The lookup picks a window by chance and the drop lands in the wrong spot.
- File drops on Windows with the handler off reach the page as a `drop` with the type `Files` and `File` objects that have a name and a MIME type but no path. The page passes them to `chrome.webview.postMessageWithAdditionalObjects`, and the app gets the full path of each from `ICoreWebView2File`, for a folder too. With the handler on, Tauri's events carry the paths, as on Linux.
- macOS, measured for #833: with Tauri's native handler on, file drops carry paths, as on Linux, and the page hears of no drag at all. Text and links from another program do nothing in a text field. With the handler off and a view of our own over the webview, files and folders still give their path, and text and links land in the text field.
- A drag that starts in the page of a module, measured for #833 on Windows and on macOS 15 and 26, docked and popped out: 14 kinds, among them `file:///` as `text/uri-list`, `DownloadURL`, the names the systems use for files, and a file the user had dropped on the module before. None gave the app a path. WebView2 marks a drag that a page starts and takes the files out of it. On macOS that was so with Tauri's handler too: WebKit only writes the address in an old type, and AppKit reads no file from that.

### Key capture (HK-04)

Measured on Linux, X11 and native Wayland alike, in the main window and a pop-out:

- Space, F1 to F12, Ctrl+R, Ctrl+F and Ctrl+P all reach a capture-phase `keydown` listener, with the body or a text field focused. GTK takes none of them (there is no menu bar), and none has a default action: no reload, find bar or print dialog.
- In a text field, Space types a space, and F-keys arrive with the field as target. `preventDefault()` on F-keys in a text field does no harm.
- Space on a focused button clicks it. `preventDefault()` on that `keydown` stops the click.
- Tauri's global `event.listen()` also receives events emitted to another window's label. Per-window events need the window-scoped `getCurrentWebviewWindow().listen()`.

From the docs, not measured:

- WebView2 has browser accelerator keys (F5 and Ctrl+R reload, Ctrl+F find, Ctrl+P print, F7 caret browsing, F12 devtools). `WebviewWindowBuilder::browser_accelerator_keys(false)` turns them off.
- macOS: Cmd shortcuts go through the app menu first. Copy and paste in text fields need an Edit menu, which Tauri's default macOS menu has.

### A window that stays empty on Linux (2026-12-29, #973)

With the DMABUF renderer off WebKitGTK doesn't composite. The web process then sends a picture of the page, and the app draws the window from it. On X11, while another app kept taking the focus, 38 of 1594 starts ended in an empty window. Without that app it was 0 of 439. It also happened in a release build (5 of 418) and before #964 (5 of 400). The main thread wasn't stuck for good, but it answered only twice a second. On Wayland I didn't see it: 0 of 143, with a draw every 50 ms.

- As long as the web process has no picture to send, a draw waits for one on the main thread, for 500 ms (`DrawingAreaProxyCoordinatedGraphics::forceUpdateIfNeeded`, WebKitGTK 2.52.6). It has none from when a page starts to come in until its files are there. That is about 20 ms.
- The files of the page come from the app. wry gives each answer to the main loop with the priority of idle work (200, `MainContext::invoke`), and GTK draws at 120. So an answer waits for as long as there is something to draw.
- Every change of the focus draws the window again. When one falls in those 20 ms, and the next ones come within 500 ms of each other, there is always a draw to do. The answers stay in the queue, the page gets no files, and so it has no picture either.

In a bad start all 24 draws in 12 seconds took 500 ms, and the answers of three files never left the queue. In 300 good starts no draw waited. With only the priority of the answers raised it was 0 of 549.

The app now draws nothing of a web view until its page has loaded (`page_start.rs`). The window shows its background until then, as it already did. With that it was 0 of 1379, with the other app beside it, and 0 of 545 in a release build. It is the same for a page that opens again after its web process ended.

### Other platform notes

- **WebKitGTK:** Tauri 2 needs webkit2gtk 4.1 (libsoup 3). The DMABUF blank-window and "Error 71" bugs on some proprietary GPU drivers (tauri-apps/tauri#9394) did not show in the nested compositor, which does not composite on the GPU, so that is not proof they are gone. Turning DMABUF off cost no CPU here and saved 35 to 40 MiB per window.
- **WebView2:** custom protocols are served as `http://<scheme>.localhost/` (so `streamline-media://` becomes `http://streamline-media.localhost/`), versus `<scheme>://localhost/` elsewhere. Build media URLs with one helper, like `convertFileSrc`. The runtime ships with Windows 10 (April 2018 or later) and 11. The installer default downloads the bootstrapper if the runtime is missing; `embedBootstrapper` adds about 1.8 MB.
- **WKWebView:** there is no WebDriver for WKWebView, so `tauri-driver` can't drive macOS; `@wdio/tauri-service` embeds a WebDriver server in the app instead. The webview needs neither a mic nor a JIT entitlement: the mic is opened by cpal in the app process (that needs `NSMicrophoneUsageDescription` and the audio-input entitlement), and the JIT entitlement is a WASM question (SPK-01).

### For PKG-06 (Linux dependencies)

- Runtime: `libwebkit2gtk-4.1-0` and `libgtk-3-0` (Debian/Ubuntu), `webkit2gtk4.1` (Fedora), `webkit2gtk-4.1` (Arch). Distros with only 4.0 are out.
- The UI plays no media, so no GStreamer plugin packages are needed beyond what the webkit package pulls in.
- No sandbox helper showed up: the process tree was the app, one network process and one web process per window.

## Decision

1. **Meters:** the host owns one meter canvas per window, and modules draw their meters into it. The host draws from the newest Channel frame, on `requestAnimationFrame`, and only when a new frame arrived. One canvas per window is what the bench measured as the cheapest renderer or close to it on every platform. Separate canvases stall on macOS from 8 on (latency p99 66.7 ms against 2.7 ms on one canvas), so one canvas per module would hit the same problem in a window with several modules. Keep 30 Hz and JSON payloads: raw bytes save nothing on Linux and cost more on Windows and macOS.
2. **Main thread:** a command that can block (I/O, locks, heavy work) is `async` (or `#[tauri::command(async)]`), because the main thread delivers Channel messages to every window, on all three platforms. Trivial commands may stay sync. No blanket lint.
3. **Pop-outs (SHL-13):** about 85 MiB per pop-out, and about 45 MiB on Linux with DMABUF off (the default, see 6), is a floor: it comes from a static page with 8 meters, not the Svelte shell with a module bundle and a store subscription. SHL-13 measures again with the real module host before it sets a budget or a cap.
4. **Song drag and file drops (UIH-05):** songs move between windows with HTML5 drag and drop and the custom type `application/x-streamline-song`. File-manager drops need the file path, and each platform gets it its own way:
   - Linux: turn Tauri's native drag-drop handler off (#818). The app hears file drags from GTK (`file_drop/webkitgtk.rs`). The handler keeps a dragged link from the page, and it takes what a page drags itself for the files of another program, so a module could hand over a file that it named.
   - Windows: turn the native handler off, because it blocks HTML5 drag and drop in WebView2. File paths come through the WebView2 drop bridge: the page's `drop` handler passes `dataTransfer.files` to `chrome.webview.postMessageWithAdditionalObjects`, and the app reads each path from `ICoreWebView2File`. That worked on the runner for files and folders. The bridge stays until Tauri ships the same thing (tauri-apps/tauri#15861).
   - macOS: turn the native handler off (#833), because it keeps every drag from the page. A view of our own lies over the webview and takes the file drags (`file_drop/appkit.rs`). Every other drag goes to the webview. The view refuses a drag that the app itself started. No module drag got that far in the measurement, so that is a guard for when WebKit writes a file in another way.
   - No pointer-event drags between windows: they need the global cursor position and window positions, which native Wayland doesn't give.
   - The custom type doesn't get to or from the page of a module (2026-12-26, #302). Such a page has an origin of its own (ADR 0005), and then WebKitGTK only shows `text/plain` of a drag from another window. Within one window it refuses the drag altogether. So #302 only drags within one window, with the pointer, and songs don't move between windows yet.
   - Pointer-event drags inside one window are fine. They work on all platforms (see the table: "Pointer drag, same window"), because the page gets the pointer position itself. The library list uses one to reorder songs (LIB-13).
5. **Hotkeys (HK-01, HK-04):** one capture-phase `keydown` listener per window. F-keys are always captured; Space is captured unless a text field has focus, with `preventDefault()` so a focused button doesn't also fire. On Windows, call `browser_accelerator_keys(false)` on every window.
6. **Linux graphics:** start WebKitGTK with the DMABUF renderer off (`WEBKIT_DISABLE_DMABUF_RENDERER=1`, set before GTK starts) and offer a setting to turn it back on. Off saved 35 to 40 MiB per window, cost no CPU here, and keeps clear of the blank-window and "Error 71" bugs on affected drivers.
7. **Events:** per-window events use the window-scoped `listen()`.

## Consequences

- Built so far: every Tauri command in `apps/desktop/src-tauri` is `async` except `app_version`, which only returns the version (decision 2). Decision 6 is built (#575), and so are the file drops of decision 4 (#577, `apps/desktop/src-tauri/src/file_drop.rs`). Song drags are built within one window (#302, `apps/desktop/ui/src/lib/song-drag.ts`), except out of the page of a module on Windows (ADR 0005). Decision 1 is built for modules with a page of their own (#864, see below). Nothing else from the decision is: no key listener.
- Open issues that take the decision: HK-01 (#328) and HK-04 (#331) for keys, SHL-13 (#318) for pop-outs, PKG-06 (#380) for the dependency list.
- The host gives each window one meter canvas (`apps/desktop/ui/src/meters/meter-canvas.ts`), and modules register their meters on it with `hostApi.showMeter` instead of drawing their own (#864). ADR 0005 has how that works with a page in a frame. The Deck, the Encoders and the status bar are still parts of the app and keep their HTML meters. The Deck gets on the canvas when it becomes a plugin (#338), and so do the Encoders (#343).
- CORE and plugin host code register commands that can block as `async`.
- The window builder turns Tauri's drag-drop handler off on every platform, and each has its own way to hear of files: GTK, a view over the webview on macOS, and the WebView2 bridge on Windows. The UI sees one "files dropped" shape (paths, position and whether Shift was held), whichever way it arrived. Tauri's own IPC handler also receives the bridge's messages. The page posts strings, as in the spike, so Tauri logs a console error for each one. An object can't be used yet: wry's listener fails on it, and WebView2 then doesn't call the bridge's listener (tauri-apps/wry#1969, an open PR, would fix that). A new kind of window, such as a pop-out, needs the same two steps on Windows. The bridge goes away when tauri-apps/tauri#15861 lands.
- A webview loads a link that is dropped on it, and then the app is gone. So the page refuses every drag that nothing took (`other-drags.ts`), and the host refuses every address but the app's own page, for every webview (`navigation.rs`; ADR 0005 has the exception for the page of a module). WebKitGTK shows dragged files to the page as `text/uri-list` without `text/plain`, and not as `Files`. The page has to leave those alone there, or the host doesn't get them. The page of a new kind of window needs `refuseOtherDrags` too.
- Native Wayland gives no window positions: `inner_position()` and `cursor_position()` read (0, 0). Saving and restoring pop-out placement, and the missing-monitor clamp, need a Wayland answer in SHL-13 (#318), which depends on CORE-12b (#176).
- The DMABUF setting is Linux-only and needs a restart, since the variable has to be set before WebKitGTK starts. The app reads it from the database file before it builds the Tauri app. `std::env::set_var` is unsafe and the workspace denies unsafe code, so when the variable is not set and the user didn't turn the renderer on, the app starts itself again with the variable set (same process id, same arguments). A variable the user set wins, whatever it says. A setting that can't be read counts as off.
- A page whose load makes no progress for 3 minutes gets a new web process, whatever the reason is (`page_start.rs`, #973). The next time it waits 6 minutes, and after that 10. Only the progress of that page counts. WebKitGTK doesn't say which web process a window has, so what the web processes compute can be of another window. A slow computer stays well within this: with 3% of one core for the whole app the page was there after 19 seconds, and the longest time without progress was 6 seconds.
- PKG-06 can take the dependency list above.
- AGT and CI: macOS end-to-end tests need the embedded WebDriver route. Native Wayland input tests can use KWin's fake input the way `spk05-wl-input` does.

## Open questions

- PKG-06 (#380) documents the DMABUF workaround.
- The DMABUF blank-window bug needs a check on a real session with the affected driver.
- Song drags between windows are not measured on macOS (#302). Other drags from a pop-out do reach the page of the main window there.
- The Windows and macOS numbers come from shared runner VMs. A run on real hardware would firm up the meter and memory numbers.
