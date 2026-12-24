# ADR 0005: how the web UI of a module is isolated (UIH-01)

- Status: accepted. The Windows and macOS findings are from source and docs, not measured (see Not measured)
- Date: 2026-12-24
- Issue: #298 (UIH-01)
- Feeds: #299 (`mount()`), #300 (hostApi), #301 (theme), #302 (dragging songs), #361 (meters), #639 (the frame belongs to the app), #261 (lifecycle), #318 (pop-out windows)

## Context

Anyone can write a module, and its web UI is a script in the webview of the app. That webview can call every command of the app. So the UI of a module has to run somewhere that keeps it away from:

- Tauri's IPC and the commands of the app;
- the page, the storage and the cookies of the app and of other modules;
- the paths of dropped files;
- the network.

It also must not open windows, or take the window of the app somewhere else. All of this has to be the same in a docked window and in a pop-out.

There are two ways to do that with a frame:

1. An origin per module. A custom protocol gives every module a host name of its own, and the browser keeps them apart by origin.
2. A sandboxed frame without `allow-same-origin`. The page gets an opaque origin, which is equal to no other origin.

A webview per module was no option. Tauri has more than one webview in a window behind its `unstable` feature, and the module windows overlap and move inside one page.

## How custom protocols look

| Webview   | Address of the protocol               | What Tauri 2.13 and wry 0.58 put in a frame                                                                       |
| --------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| WebKitGTK | `streamline-module://localhost/`      | No scripts. `window.webkit.messageHandlers.ipc` is there, and wry says its messages come from the top page        |
| WKWebView | `streamline-module://localhost/`      | No scripts. `window.webkit.messageHandlers.ipc` is there, and wry says its messages come from the frame           |
| WebView2  | `http://streamline-module.localhost/` | All the scripts, so `__TAURI_INTERNALS__.invoke` and the invoke key. `window.chrome.webview` can be there as well |

Tauri counts every protocol that the app registers as local. A page on such an address has the rights of the window it is in. So with an origin per module, only the invoke key is left between a module and the commands of the app. On Windows the frame has that key.

With an opaque origin, the `Origin` header of a request is `null`. Tauri can't parse that as a URL, so its `ipc:` protocol refuses the request, whatever key comes with it. On Windows Tauri then tries `chrome.webview.postMessage`. WebView2 gives a message from a frame to the `WebMessageReceived` event of that frame. wry and `file_drop/webview2.rs` listen to the one of the webview, which only gets the messages of the top page.

## Measurements on Linux

WebKitGTK 2.52.6 in a headless compositor. A page tried everything I could think of, and a TCP server on localhost counted the connections. Both columns have the same Content-Security-Policy.

| What the page tried                                   | Sandbox with `allow-same-origin` | Sandbox without it |
| ----------------------------------------------------- | -------------------------------- | ------------------ |
| `localStorage`, `sessionStorage`, IndexedDB, `caches` | They work                        | `SecurityError`    |
| Cookies                                               | Always empty                     | Always empty       |
| The document of the app                               | `SecurityError`                  | `SecurityError`    |
| `alert()`, `window.open()`, another address on top    | Blocked                          | Blocked            |
| `fetch`, WebSocket, images and so on from the network | Blocked by the policy            | Same               |
| `<link rel="preconnect">` and `dns-prefetch`          | They get through                 | Same               |

Other things I found:

- Without any sandbox, `alert()` in a module stops the whole app until someone closes it.
- `'self'` in the policy matches nothing in a page without an origin. The sources have to be spelled out.
- An `import()` in that page is a CORS request, so the files need `Access-Control-Allow-Origin: *`.
- The `sandbox` directive in the policy works the same as the attribute on the frame.
- No policy covers `preconnect` and `dns-prefetch`. A module can put data in a host name, and the lookup takes it out of the app. WebKitGTK has two switches for this, `LinkPreconnect` and `LinkDNSPrefetch`. With both off there is no connection and no lookup (I checked with `strace`).
- Eight frames cost about 15 MiB more than none (86 against 71 MiB for the web process). All eight had run their script within 35 ms.
- WebKitGTK gives a frame no `load` event for an answer without a content type.

## Decision

### A sandboxed frame with an opaque origin

The sandbox is `allow-scripts allow-forms`, never with `allow-same-origin`. It is on the frame and in the policy of the page, so the page has it as well when something else opens it. The docked window and the pop-out use the same component for it, `ModuleFrame.svelte`.

### One protocol, with the module id in the path

| Path                                    | What it gives                                                     |
| --------------------------------------- | ----------------------------------------------------------------- |
| `/<module id>/`                         | The page, which the host writes                                   |
| `/<module id>/page.js`                  | The script of the host in that page (`ui/src/module-page/`)       |
| `/<module id>/<package SHA-256>/<path>` | A file from `ui/` in the package. The module starts at `index.js` |

The id is not in the host name, so the `frame-src` of the app is one exact address on Windows. A module id can also be longer than a part of a host name may be.

- Only a module in `ModuleUis` has a UI. The list is empty when the app starts. The lifecycle (#261) puts a module in it and takes it out again.
- The files come from the unpacked package in the plugin cache. The path in the URL is decoded once and looked up in the list of names from the package. It never becomes a path on the disk by itself, so `..`, an encoded slash and another case are names that the list doesn't have.
- A file has to be a regular file with the size and the CRC from the package. A link to something else is an error.
- The hash is in the URL and nothing is cached, so a frame can't mix two versions.
- The page may load the files of its own module, inline styles, `data:` and `blob:` images and `data:` fonts. It has no `eval`, no workers and no frames. A module can't change that, because it doesn't write the page.
- Every other answer has the policy `default-src 'none'; sandbox`. An HTML or SVG file from a package never runs a script as a page of its own.

### The script of the host runs first

It keeps Space and the F-keys from the module like the app does (`captureAppKeys`), and refuses files that are dragged over it. It tells the window around it whether the module loaded, and when the user presses in it. Then it imports the module. The call of `mount()` (#299) and the port for hostApi (#300) go there.

### The windows of the app stay on the app

They open no other page and no new window. The sandbox blocks both for a module already, but a user can drag a link out of a module and drop it on the app. On Linux and macOS wry doesn't say if it asks about a frame or about the window, so there the page of a module can open in the place of the app. Its script then goes back to the app and doesn't import the module.

### WebKitGTK has both link switches off

This needs WebKitGTK 2.42 or newer.

## Consequences

- A module has no `localStorage`, no IndexedDB and no cookies. It keeps its data through hostApi, where the host can limit it and remove it.
- The app hears no keys, clicks or focus from inside a frame. The script of the host has to pass on what the app needs. For the hotkeys (#328, #331) that takes a `MessagePort` that the module can't get at, and a check of `isTrusted`. Without those a module could press a hotkey by itself. The messages that are there now only change how the window of that module looks, so it gains nothing by sending them.
- The theme (#301) has to be sent to the page. The CSS variables of the app don't reach it.
- The meters stay on one canvas per window that the host owns (ADR 0004). A module says where its meters are (#361).
- `streamline-media://` refuses the origin `null`, so a module can't show cover art yet. #300 has to settle that.
- Dragging a song in or out of a frame (#302) is not measured.
- A module can still hang the window it is in with an endless loop. WebKit runs the frames in the process of the page. The audio is not in that process.
- `<input type="file">` works. The module gets the contents of what the user picks, and not the path.

## Not measured

`module-ui.e2e.ts` runs a hostile module in the real app on Linux, docked and popped out. We can't run that on Windows and macOS yet. Check these on a real machine before modules of others can be installed there:

- WebView2: a call through `__TAURI_INTERNALS__` in the frame is refused, also when Tauri falls back to `postMessage`.
- WebView2: messages from a frame, with and without files, don't reach the listeners of the app.
- WebView2: `preconnect` and `dns-prefetch`. I found no switch for them.
- WebView2: WebRTC. Our policy doesn't stop it. WebKitGTK here has no WebRTC. Chrome 152 has a [`Connection-Allowlist`](https://developer.chrome.com/blog/connection-allowlist-announcement) header that blocks WebRTC by default, so try that first.
- WebView2: whether a frame can take the focus from a text field of the app, and what a file does that is dropped on a frame.
- WKWebView: all of it. Start with the sandbox and the policy on a custom protocol, then `preconnect` and `dns-prefetch`.
