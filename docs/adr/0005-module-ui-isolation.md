# ADR 0005: how the web UI of a module is isolated (UIH-01)

- Status: accepted. On Windows and macOS only drags are measured, of songs, and of files and links (#833). The other findings there are from source and docs (see Not measured)
- Date: 2026-12-24
- Issue: #298 (UIH-01)
- Feeds: #299 (`mount()`), #300 (hostApi), #301 (theme), #336 (messages), #302 (dragging songs) and #864 (meters), which are built, #639 (the frame belongs to the app, and the settings page), #261 (lifecycle), #318 (pop-out windows). #811 (PLG-27) added what happens when a module floods or hangs the app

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
- A link that is dragged out of a module, and dropped on the app or on the module itself, opens nothing on Linux. I tried eight kinds of links with a simulated mouse. The likely reason is that wry takes every dropped address for the path of a file, and WebKit then doesn't hear of the drop.
- When the page of a module opens in the place of the app and goes back, WebKit brings the app back as it was, but the host no longer talks to that page. It went on showing "OFF AIR" while the app was on air.
- An answer of a protocol stays in the memory of the app until the webview has taken it. With a thread from the shared pool for each request, 300 requests for a file of 16 MB took a debug build of the app past 8.5 GB, and then I stopped it.

## Decision

### A sandboxed frame with an opaque origin

The sandbox is `allow-scripts allow-forms`, never with `allow-same-origin`. It is on the frame and in the policy of the page, so the page has it as well when something else opens it. The docked window and the pop-out use the same component for it, `ModuleFrame.svelte`.

### One protocol, with the module id in the path

| Path                                    | What it gives                                                     |
| --------------------------------------- | ----------------------------------------------------------------- |
| `/<module id>/`                         | The page, which the host writes                                   |
| `/<module id>/settings`                 | The same page, which starts at `settings.js`                      |
| `/<module id>/dialog`                   | The same page, which starts at `dialog.js`                        |
| `/<module id>/page.js`                  | The script of the host in that page (`ui/src/module-page/`)       |
| `/page.js`                              | The same script, for the page of an error                         |
| `/<module id>/<package SHA-256>/<path>` | A file from `ui/` in the package. The module starts at `index.js` |

The id is not in the host name, so the `frame-src` of the app is one exact address on Windows. A module id can also be longer than a part of a host name may be.

- Only a module in `ModuleUis` has a UI. The list is empty when the app starts. The lifecycle (`ModuleLifecycle`) puts a module in it once its package is loaded, and takes it out when the module is turned off or gets another package.
- The files come from the unpacked package in the plugin cache. The path in the URL is decoded once and looked up in the list of names from the package. It never becomes a path on the disk by itself, so `..`, an encoded slash and another case are names that the list doesn't have.
- A file has to be a regular file with the size and the CRC from the package. A link to something else is an error.
- The hash is in the URL and nothing is cached, so a frame can't mix two versions.
- The page may load the files of its own module, inline styles, `data:` and `blob:` images and `data:` fonts. It has no `eval`, no workers and no frames. A module can't change that, because it doesn't write the page.
- A file has the policy `default-src 'none'; sandbox`. An HTML or SVG file from a package never runs a script as a page of its own.
- An error is a page with only the script of the host.

### A module can't load without end

| What                        | Limit                                       | Why                                                                                         |
| --------------------------- | ------------------------------------------- | ------------------------------------------------------------------------------------------- |
| What a module loads at once | 200 MB                                      | It is the most that a package may hold, so a module can always load all of its files once   |
| After that                  | 1 MB per second, saved up to 200 MB again   | Enough for a module that shows the same images again and again                              |
| Files at the same time      | One per module, on a thread that is its own | The encoders use the shared pool for passwords and connections. A module can't fill that up |
| Files that wait             | 5,000, as many as a package can have        | The queue has to end somewhere                                                              |
| Requests of any kind        | 20,000 at once, then 200 per second         | Four windows with 5,000 files each. An endless loop gets there in about a second            |
| Pages, of all modules       | 1,000 at once, then 20 per second           | Every window opens one. A module can also open that of another                              |

Past a limit the module gets the status 429. Past the limit on requests the app stops it as well (see [A module that floods or hangs the app is stopped](#a-module-that-floods-or-hangs-the-app-is-stopped)). All windows of a module share the limit. There is no limit on the size of one file: the 200 MB counts for it too. A limit on simultaneous reads alone does not help, because it is the answers that pile up and not the reads.

With this, 20 requests for a file of 16 MB get 12 answers, and the app goes from 222 MB to 295 MB at most.

### The script of the host runs first

It keeps Space and the F-keys from the module like the app does (`captureAppKeys`), and refuses files and links that are dragged over it. It tells the window around it whether the module loaded, and when the user presses in it. It answers when that window asks whether it is still there. Then it imports the module and calls its `mount(element, hostApi)`.

A module can hang while it is imported, and WebKit then cuts it off (see [A module that floods or hangs the app is stopped](#a-module-that-floods-or-hangs-the-app-is-stopped)). When a message is on its way at that moment, the web process can crash, with the page of the app in it. So nothing of the module runs before the window has answered on the port of hostApi. With the answer still on its way, 8 of 54 modules that hung from the start took the page along.

`document.open()`, `write()` and `writeln()` throw an error in a module, because a new document takes the listeners of the host off the window.

This keeps the page in order for a module that means well, and it is not a wall. The script of the host runs in the same page as the module, so a hostile one can still get around it, for example with a `preventDefault` of its own on `Event.prototype`. It then has this:

- Space and the F-keys while it has the focus. On Windows the browser keys are off in every window (`browser_accelerator_keys(false)`), so F5 doesn't reload the page of the app there. Copy, cut, paste, undo and select all stay on.
- The contents of files that the user drops on it, as with `<input type="file">`, and not their paths.
- Links that are dropped on it, so the webview may open them in the place of the app. The next part is what holds then.

### hostApi goes over a port

The page makes a `MessageChannel` and sends one end to the window around it, before it imports the module (`module-page/host-api.ts`). The window answers there (`modules/module-connection.ts`). The port only keeps the messages apart from the others in the page. It is no secret for the module, because `hostApi` runs in its page.

So what holds against a hostile module is on the other side:

- The page never says who it is. The window that has the frame gives the host its own window id, and the host looks up the instance and what its manifest requires. In a pop-out the host also checks that it is the window of that pop-out.
- What comes over the port is text with a limit on its length, and it is checked before anything uses it.
- Everything has a limit: the commands, covers and subscriptions that are not answered yet, and the messages that are open. The limits belong to the run of the module in that window. A module that opens its page again, or sends a new port, doesn't get new ones.
- Commands to one instance go out one at a time. Two commands that a webview sends at once can arrive in either order.
- When another module in the page hung, the answer to a command or a subscription can be lost (see [A module that floods or hangs the app is stopped](#a-module-that-floods-or-hangs-the-app-is-stopped)). What a module next to it asks after that would wait for that answer forever. So when the page subscribes to the store again, every subscription starts again. A command without an answer fails, because it may have been done and must not be done twice.
- When the module stops, the window closes the port. Commands that still wait there are never sent.

The state doesn't go through the store of the page of the app. Every subscription has a channel of its own from the host, with only what the module may read. Each update waits for the module to have taken the one before it. A module that is slow gets a snapshot instead of a backlog, and holds up nobody else.

`streamline-media://` keeps refusing the origin `null`. The window reads the cover and sends the bytes over the port. So a module can get covers and no other files, at most one at a time.

### Songs are dragged with the pointer, and the app checks the drop

A drag of songs (#302) belongs to the page of the app (`lib/song-drag.ts`). A window that takes songs registers there, and a drag asks which of them is under the pointer. A module does both through hostApi (`modules/page-song-drags.ts`), so a Deck or a Library that becomes a plugin works the same.

This is what WebKitGTK does (2026-12-26, with a real X11 pointer and through WebDriver):

- After a press in a frame, that frame has the pointer until the user lets go. Its page also gets the moves outside of the frame. The page of the app and the other frames hear nothing. Only `display: none` on the frame ends that, and it blanks the page.
- In that time the app does see `:active` on the frame, for as long as the button is down, and `:hover` while the pointer is over it. The page can't change either.
- After the user lets go, the app gets a `pointerover` with the place and the keys. When the pointer keeps still, that only comes about 0.2 seconds after something in the page changes. Without our help that is the clock in the status bar, up to a second later. So the app changes something itself as soon as the button is up (`layOutPage`). Nothing of that shows.
- `:active` is on the frame for a press with any button. It also stays there when the press opens a list of a `<select>` or a menu: that has the mouse when the user lets go, so WebKit never hears of it. When it closes, the app hears of the pointer again, and `:active` goes away. That looks just like the end of a drag.
- WebKit also goes on thinking that the main button is down after a press that opens the list of a `<select>`. So it takes the next press for that of a second button. The page gets a `mousedown` and a `pointermove` for it, and no `pointerdown`. A `click` does come. I read that in the source of 2.52.6 (`pointerIsPressed` in `PointerCaptureController.cpp`) and saw it in a window with only WebKitGTK in it.
- With a still pointer, the keys in that event are those of the last key that went down or up. After the user lets go of Shift, it keeps saying Shift until the next key.
- A drag of the browser itself (HTML5) doesn't leave the frame at all: WebKit refuses it between frames with different origins.
- `navigator.userActivation` says nothing here. It turns on and off with every script that Tauri runs in the page.

So the page passes the pointer on, and the app trusts little of it. Take a hostile module that may read the library:

- It can't start a drag by itself. Without a press of the user in its frame, the drag is refused (`denied`).
- It can't turn a click into a drop. The pointer has to be outside of the frame while the button is still down, and the app has to hear the pointer over the same window as the page says.
- It can say that the songs are over another window than they are. That window then shows that it takes them until the user lets go, and nothing drops there.
- It can say that Shift is held when it isn't, and so replace the song that a deck plays. So a key only counts when the system says so too, as soon as the app sees that the button is up. When the user lets go of Shift in the same moment as the button, it can be too late, and then a deck that plays refuses the songs.
- Under Wayland the system can't tell which keys are held. There a key counts when the event of the app has it too, and one case stays: the last key that the user pressed was Shift, and the pointer keeps still after the drop. Then the event of the app has Shift as well (see above), and the word of the module is all there is.
- It can't say where songs come from. `fromHere` in what a module hears comes from the app.
- It hears nothing about songs of others, except while they are over its own window: where they are in its own coordinates, and at the drop their ids. For that its manifest has to require `streamline:library@1`.
- The browser itself tells it where the pointer is until the user lets go, also outside of the frame. That is so for every press in a frame, and we can't stop it. The app never tells.
- It can send as many moves as it likes. The app looks at one for each frame that it draws.

So a press outside of an open list, or a click after Escape closed it, could drop a song of a hostile module on what is under the pointer. A drag with the middle button could too. The system does know where a press was, with which button, and what had the mouse. So on Linux and macOS the app also keeps the last press in its main window (`last_press.rs`, #876). When the button is up, that has to be a press of the main button in the frame, with no list or menu open since. Otherwise nothing drops. GTK tells about a press before WebKit hears of it (`button-press-event`), and that something else has the mouse (`grab-notify`). On macOS that is a monitor of the events of the app (`NSEvent`) and the notification that a menu opens. The app asks for this in `module_drag_input`, at the moment that it also asks for the keys. When there was no press yet, as with WebDriver, it goes on without. Another button during a press of the main one changes nothing there, because the user can bump the wheel while dragging.

That list also cost the user the first press after it (#886). After a choice or after Escape the page got no `pointerdown`, so nothing started that waits for one: a drag of songs out of a module or out of the Library, a drag of a window by its title, or what a module does at a `pointerdown` of its own. A button still worked, because that waits for the `click`. So the app keeps the last press of the main button in each of its windows (`lost_release.rs`). When that very press opens a list and WebKit doesn't hear of its release, the app gives WebKit that release right before the next press, at the place of the `<select>`. For the page that looks like a quick click on the box, which is over before the list has the mouse: it gets a `pointerup`, a `mouseup` and a `click` there, only later. The app never makes up a press. A release can get lost in other ways, as when the screen locks or a right click opens a menu during the press. A late `click` could then push the button that the user held, so there the app does nothing. WebKitGTK says which press opened a list: `show-option-menu` has its event, with the same time, and the place of the box. When the keyboard opened the list there is no event. That is the same on X11 and on Wayland. An older press never counts because a list opens later.

WebKit has two open bugs that come close: a press on a `<select>` gives no `mouseup` ([197612](https://bugs.webkit.org/show_bug.cgi?id=197612)), and the first press after a drag of the browser itself gives no `pointerdown` ([202287](https://bugs.webkit.org/show_bug.cgi?id=202287)), by the same `pointerIsPressed`. I didn't find one about the list of WebKitGTK. Once WebKit hears of the release by itself, `lost_release.rs` can go.

A finger and a pen count as a press there on Linux. GTK makes a press of the main button out of the first finger, and a pen gives one itself. I read that in the source of GTK 3.24.52 and WebKitGTK 2.52.6. With a finger I only tried a drag on Wayland. It didn't arrive, 0 of 3 before #876 and with it. I didn't try a pen.

WKWebView on macOS does what WebKitGTK does. WebView2 on Windows does not:

- It never shows the app `:active` on the frame.
- `:hover` stays on the frame that the user pressed in until the user lets go, wherever the pointer is. There is one exception. When the pointer goes over another frame in the same moment as the press, that one gets `:hover`, and the app hears the pointer come over it with the button down. I saw it at 0 ms after the press, and no longer at 5 ms.
- After the user lets go, it tells the app at once where the pointer is, with the right keys.
- The app hears `pointerover` and `pointerout` of the frame itself, with the buttons in them. That includes the pointer leaving the window. When a drag ended outside of the window, the app only hears of the pointer again at its second move in the window. A pointer that jumps back into the frame in one move, as a program can do, gets its next drag refused.
- An open list of a `<select>`, a date picker and a context menu are windows of their own, which can hang over a deck or another module. The app hears nothing when the pointer goes from the frame into one of those. For the app it is still over the frame. Only for the suggestions of a `<datalist>` it hears that the pointer left the frame.
- An open context menu has the mouse for as long as it is open, also outside of the menu. So the app hears nothing when the pointer goes from the frame to a deck. The menu of the app itself (Alt+Space) does the same. The press that closes the menu does arrive where the pointer is: in the page of the app, or in the page of another module. An open list or date picker doesn't do this. The app hears where the pointer goes outside of those.
- After a click with the middle button in a page that can scroll, the page scrolls along with the pointer until the next press. In that time the app hears nothing of the pointer. When the next press is on a deck, the app doesn't hear that one either, only that the user lets go. In another module it looks the same.

So on Windows the page of the app can't tell a drag from a click, and it asks the system (`modules/frame-press.ts`). The command `module_drag_input` says where the pointer is in the window, whether the main mouse button is down for a press in that window, and which of Shift, Ctrl and Alt are held (`system_input.rs`). The user presses in a frame when the button is down, and that frame is what the pointer was over when the button was last up. `:hover` can't say that, because a quick drag can take it off the frame before the message of the page arrives. The pointer is outside when the element at its place is not that frame. The app asks at most once for each frame that it draws, and only when a module says that the user presses or lets go in it, and from such a press until the user lets go.

The answer of the system can overtake what the app hears of the pointer. The app mostly hears of an event within 17 ms, but I also saw 37 ms. Say that the pointer rests on a hostile frame, and the user goes on to a deck and presses there. Then the answer can say that the button is down before the app hears that the pointer left the frame. So the app goes by the time in each event (`timeStamp`), and not by when it hears of it:

- The pointer has to have come over the frame before the app asked the system.
- After a press in the frame, the first event without a button is the one where the user lets go. When the app hears of one from before it knew that the button was down, the user pressed elsewhere, and the drag ends.
- That event can also be from between the question and the answer. Then the user let go before the answer, or the user let go, went on and pressed elsewhere, all before the answer. So after that event the app asks the system once more. When the button is down again, the drag ends. When the user has let go again by then, only the event of that second press can end it. When it was in another module, the page of that module has to say so in time (see below).

That holds in whatever order the answer and the events come in. When the user presses within about 40 ms after the pointer came over the frame, the app may not know yet that it is there, and then it refuses the drag. Only a program is that quick. The clock of WebKitGTK's events is not that of the page (half a second apart here), so these checks are only for WebView2.

A click on an option in an open list is no press in the frame, but it looks like one: the button is down, and for the app the pointer never left the frame. So the system also says whose press it is (#870). Windows gives the mouse to the window where the user presses, until the user lets go. For a press in a page that is the webview, which is a part of the window of the app. For a press in a list or a menu it is that list or menu, and then the command says that nobody presses.

The user can also press on the `<select>` itself, and let go in the list. That is a press in the frame, and the webview keeps the mouse. So the system also says whether another window covers the place of the pointer. Then the pointer is not over what the app has there, and nothing drops.

The press that closes a context menu, or that ends the scrolling after a click with the middle button, is a press in the window of the app again. But for the app the pointer is still over the frame that it was in before. So a press or a letting go anywhere else ends what a module says about a press in its frame (`newsFromElsewhere` in `modules/frame-press.ts`). The app hears that itself when it is in its own page. For another module the script of the host says it from the page of that module (`pressed` and `letGo` in `module-page/page-message.ts`). That script listens before the code of the module runs, so the module can't keep it quiet.

A module can also say it when it isn't so, a thousand times a second, and so end each drag of another module. So the app only believes a press that a page reports when the system says that the pointer is over that page (#876). While a drag goes on that surely began in its frame, which is when the pointer was still in it at the first answer of the system, that isn't enough: the pointer can also be over the other page because the user drags over it. The app sees the button down in every frame that it draws. So a report only ends such a drag when the app didn't see it down for 100 ms, as when it hung. Nobody lets go, goes to another page and presses there in less.

On Linux and macOS the checks with `:active` and `:hover` stay, and only the keys at the drop and the last press come from the command.

A module gains nothing by it:

- The page of a module can't call the command. Tauri refuses it for every page that isn't of the app.
- The page of the app never passes an answer on.
- A pop-out can only ask for its own window, and for a module that may not read the library the command refuses.

A finger or a pen is no mouse button for Windows, so a drag out of a module with one is still refused there.

I measured this on 2026-12-26 in the debug app, with a mouse and keys that a program moves through the system: XTEST on X11, and on the runners of GitHub `CGEvent` on macOS 26 and `SendInput` on Windows Server 2025 with WebView2 158. On Windows also with the page at 80%, and on a screen at 150%.

- Songs go from a module to a deck, to another module and to another place in its own window. In a window that popped out they only go to another place in it. A click never drops anything.
- Shift, Ctrl and Alt count when the user holds them. Shift still counts when the user lets go of it 20 ms after the button. At 0 ms it was missed at least once on each of the three.
- A hostile module said all the time that the user pressed in it. It was refused while the pointer was only over it, and while the user dragged over it from another module, from the Library or from another program. On Windows I also had the pointer go over it 0 to 20 ms after a press in another module, 45 times. A click in it gave it no drop either.
- On Windows the pointer also rested on the hostile module, and then the user went on and pressed on a deck, in another module or in another program, 0 to 30 ms after the pointer got there. The module got nothing in 435 tries. Before the checks on the time, its songs dropped in 10 of 330.
- A quick drag still works there. Of 84 drags from a module to a deck in 40 to 120 ms, and 35 that left the window of the module 0 to 10 ms after the press, all arrived.
- An open list of a `<select>` hung over a deck and over another module on Windows, and the user clicked on an option while the hostile module said all the time that the user pressed in it. The same with a context menu, and with a date picker over the deck. A song of that module dropped in all 24 tries of each. It also did when the user pressed on an option and let go on the deck beside the list, and when the user pressed on the `<select>`, let go in the list and then went on to the deck. With the checks of #870 nothing dropped in 360 tries, also not over the background or with a `<datalist>`.
- The user also pressed outside of what was open, on the deck or in the other module, while the hostile module said all the time that the user pressed in it. 24 tries each, or 48 where it says so. Before a press elsewhere ended that, its song dropped in these cases:
  - With a context menu open: in 24 tries on the deck, and in none in the other module. In 8 when the user went on to the deck right after the press in the other module.
  - While the page scrolled along with the pointer: in 24 on the deck and in 24 in the other module. In 8 when the user went on to the deck after that, and in all 48 of both when the user went on at once.
  - With the menu of the app itself open: in 1 on the deck and in none in the other module.
  - With a list or a date picker open, after Escape closed a menu, or after a press on the title bar: in none.
- Now nothing drops in any of those cases.
- The app hung on Windows for 150 to 400 ms while the user clicked in the hostile module, went on and pressed on the deck or in another module. Nothing dropped in 96 tries, and also not in 96 tries before the app asked the system once more. So I only saw that case in a test.
- For #870 I did 300 more drags of 40 and 60 ms on Windows, before it and three times with it. 295 arrived before it, and 295, 296 and 295 with it. In the 21 drags of 40 ms of the series above I once missed 2 with it, and another time 1. All of these misses took 40 ms and only left the window of the module in the last 15 ms, so the app never got an answer with the pointer outside. Only a program is that quick.

On 2026-12-27 I did the same on Linux and macOS for #876: the pointer in what a hostile module opened over a deck or over another module, while that module said all the time that the user pressed in it and dropped songs. 24 tries each, on X11, on Wayland (the fake input of KWin) and on macOS 26. Before the app looked at the last press, this many of its songs dropped:

| What the user does                                               | X11 | Wayland | macOS |
| ---------------------------------------------------------------- | --- | ------- | ----- |
| presses on the deck with a list open                             | 19  | 14      | 0     |
| presses in the other module with a list open                     | 14  | 11      | 0     |
| closes a list with Escape, pointer over the deck                 | 16  | 0       | 16    |
| closes a list with Escape, pointer over the other module         | 14  | 10      | 12    |
| presses on the deck with a context menu open                     | 0   | 1       | 0     |
| closes a context menu with Escape, pointer over the deck         | 2   | 0       | 3     |
| closes a context menu with Escape, pointer over the other module | 15  | 9       | 10    |
| drags to the deck with the middle button                         | 15  | 12      | 3     |
| drags to the other module with the middle button                 | 14  | 12      | 1     |

Now none does: 0 in 912 tries on X11, 0 in 912 on Wayland and 0 in 1056 on macOS. That is with the cases above, and with these, where nothing dropped before either:

- A click on an option, in a context menu, on a day in a date picker and on a suggestion of a `<datalist>`.
- A press in one of those that the user lets go beside it, on the deck or on the other module.
- A press on the `<select>` or with the right button that the user lets go in the list or menu.
- A press outside of an open date picker or `<datalist>`, and a press after a click with the middle button.

On macOS the list of a `<datalist>` is as wide as its field, so it never hung over anything else.

Real drags work as before, 216 on each: to a deck, to the other module, in 40 to 120 ms, out of the window at once, and after a list or a menu was open. On X11 and macOS all arrived. On Wayland 214 arrived before and 215 now. The one that didn't took 60 ms, and the app drew nothing while the pointer was outside of the module. For macOS I have no count from before, because GitHub had no machine for it.

For #886 I measured the first press after a list on Linux, on 2026-12-27, with a drag of a song out of a module and out of the Library to a deck, and of a window by its title. This many arrived, after a choice in the list and after Escape together:

| System                       | Before  | Now        |
| ---------------------------- | ------- | ---------- |
| X11 with KWin                | 0 of 60 | 120 of 120 |
| X11 without a window manager | 0 of 12 | 120 of 120 |
| Wayland (KWin)               | 0 of 60 | 120 of 120 |

After a press beside the list all of them arrived, before and now, because WebKit does hear the user let go of that press. In a window with only WebKitGTK in it, 10 tries each with KWin, with xfwm4 and without a window manager, the page got no `pointerdown` after a choice or Escape in a list. It always got the `click` on a button there. After a context menu or a date picker it got everything, and also when the keyboard opened the list (5 tries each).

The hostile module of #876 also got nothing out of the release that comes late. It said every 30 ms that the user dragged its song to the deck, while the user chose something or pressed Escape and then clicked on the deck, or clicked in the module and went to the deck. 0 songs dropped in 216 tries on X11.

The late release pushed no button either, 20 tries each on X11 with and without KWin and on Wayland: a button that the user held during a right click, before the keyboard opened a list, and a button that comes in the place of the box, or over it, after the choice.

On Windows a hostile module also said all the time that the user pressed or let go in it, while the user dragged songs from another module to a deck, some of them over the hostile one and some in 60 ms. Before #876 none of 288 arrived. Now all 288 do. Of 200 drags of 40 and 60 ms without that, all arrived before and after.

These checks depend on what a webview does later on. On Linux and macOS, if `:active` works but `:hover` stays true, every drag out of a module ends after a second and nobody hears why. If `:hover` stays false, nothing keeps a module from turning a click into a drop, because the pointer then always counts as outside. On Windows, if the app no longer hears the pointer come over a frame, every drag out of a module is refused. If it no longer hears the pointer leave, a module can take a press elsewhere for its own. If WebView2 no longer takes the mouse for a press in a page, every drag out of a module is refused as well.

These limits stay on Windows:

- When a press in one module closes the context menu of another, that same press can't drag songs: 0 of 48 arrived. The next one can: 24 of 24. Before #876 that one was refused too, 0 of 10.
- When a program goes from one module to another and presses there in the same moment, the answer of the system can overtake the event of the pointer. Then that drag is refused: 4 of 8 before #876 and 5 of 8 with it. With 10 ms or more in between, all 88 arrived, before and with it.
- A page that hangs says late that the user pressed or let go in it. That can refuse or end a drag elsewhere, and a hostile page can do the same on purpose. It takes one of these: the pointer was already outside of the module where the drag began at the first answer of the system, or the pointer is over the page that hangs and the app itself didn't see the button for 100 ms.
- When the user ends the scrolling with a press on a deck or on another module, that window can show until the user lets go that it takes the songs of a hostile module. Nothing drops.

And these on Linux and macOS:

- While a list or a menu of a hostile module is open, the window under the pointer can show that it takes songs. Nothing drops.
- When the user presses the wheel or the right button during a drag, the songs go nowhere: 0 of 40 arrived on X11 with each, and 0 of 40 on Wayland. With the wheel that was so before #876 as well. The cause is not the one of #886. At that second press WebKitGTK gives the mouse to the page that is under the pointer then, and when the second button goes up, `:active` leaves the frame. So the page of the module hears nothing more, or the app thinks that the user let go. Turning the wheel does no harm: 80 of 80 arrived. Neither does a side button, 40 of 40. I tried it once with each button in a window with only WebKitGTK in it: a drag goes on when the program keeps the other buttons from WebKit while the main one is down. That isn't built. I didn't try any of this on macOS.

One more thing can go wrong for a module that means well. After a drag of the browser itself, such as of selected text from one frame to another, `:active` stays on the wrong frame until the next press. The first drag of songs after that is refused. The script of the host keeps the browser from dragging anything out of an element that has songs.

### The page gets the theme and the language before `mount`

The CSS variables of the app don't reach the page. So the first message over the port (`connected`) has the values of the colors in the theme, and the language of the app. The script of the host puts the colors on the root element of the page, as the app has them. When the values change in the window around it, the page gets them again (`themed`). A docked window and a pop-out each read them from their own page. There is no switch for the theme yet. It has to change an attribute of the root element, such as `class`, because that is what the window watches (`lib/theme.ts`).

The names of the variables are in `sdk/js/components/src/theme.css`, which the app itself uses too. Modules write these names in their CSS, so they stay for a whole major version of the host API.

The messages of a module are files in `ui/messages/`, one per language. The page that the host writes names the languages that the package has, so nothing asks for a file that isn't there and the manifest needs no list. The script of the host loads the file for the language of the app and the English one, and `mount` waits for them. It runs in the page of the module, and that is fine: what goes wrong there only changes the texts of that module. A file that can't be used never keeps the module from loading.

The language doesn't change while a page is open, because `mount` has put the texts in the page by then. A language picker has to open the pages of the modules again.

### The settings dialog is of the app, with a page of the module in it

The app draws the settings from the manifest itself (#639). It also has the frame of a window, the title bar, the gear and the dialog around the settings. A module can only fill a frame, so there is nothing for its CSS or its script to change. A dialog that it draws covers its own frame.

A module that needs more than the form gets a second page in that dialog (`[settingsPage]`). It is the same frame in the same sandbox, from the same component (`ModuleFrame.svelte`), and the same goes for a pop-out later on. It gets less than the page in a window:

- It can change a setting of its own manifest, to a value that the manifest allows. The app checks both, and keeps it until the user presses Save, as it does for the form. The page never says which window it is about.
- It has no messages, covers, songs or meters. The app refuses those there with `unsupported`, also when the page asks for them without `hostApi`.
- The height comes from the manifest. The page has no way to ask for another one, so it can't move the dialog or push its buttons away.
- It can say that it has something unsaved, such as a wrong entry. Save then saves nothing and gives the page the focus. Cancel, the X and Escape always close the dialog, so a module can't keep the user in there.
- It can close the dialog, because Escape in a frame has to come from the page. The dialog closes itself then, and no key goes to the rest of the app. A module that lies about it closes its own settings and nothing else.

Nothing changes before Save (#962). What the user changes, in the form and on the page, is in one list in the dialog (`WindowSettings.svelte`). The dialog and the page show the saved values with that list on top. Save sends the list to the host, and Cancel throws it away with the dialog. So the window, the logic and the host never get a value that isn't saved, and a maker can't forget to undo one. We could also have left this to the page, with an event for Save and one for Cancel. Then each maker writes that again, and a page that hangs keeps what the user changed.

The page tells of a change over its port, and a field in it only has one once the user leaves it. A press on Save takes the focus out of the page, but the message can come after the press. So at Save the app first asks the page for what it still has (`saving`). The script of the host takes the focus off the field. It answers (`readyToSave`) once the page has the answer to every save that it sent, and the module had its turn after that. A page that calls `setUnsaved(false)` after its save is then ready at the first press. The app waits for a second at most, as the page can hang, and then saves what it has.

"Use as default" saves the window in the same way, then makes its values the default and leaves the dialog open. When another window changes the default meanwhile, the settings that the user didn't touch show the new value.

An update of the module can change the settings while the dialog is open. A change that no longer fits then shows as a wrong entry, which stops Save. The change of a setting that is gone is dropped, and so is one that no longer fits and that only the page shows, as the form has no place to show it.

The app doesn't hear Tab in a frame either. An empty stop after the page gives the focus to the next button of the dialog. Without that it goes to what is behind the dialog.

In WebKitGTK, after a click in the page, `document.activeElement` of the app can still be what had the focus in the dialog before. So that stop doesn't go by it.

A page can also take the keyboard. Until the user has clicked in it, WebKitGTK ignores its `focus()`. After one click, a page that calls `window.focus()` and `focus()` on a field of its own gets every key, also while the user is at a button of the dialog or at a question of the app. `inert`, `visibility: hidden`, `display: none` and `pointer-events: none` on the frame don't prevent that. The app does get a `focusout` then, and `document.activeElement` is the frame. So the dialog gives the focus back, unless the user went there with Tab, has the pointer on the page or used touch last. At the question it always does. Measured in WebKitGTK, that takes 8 ms. When it happens more than 5 times in a second, the dialog closes the page.

The app can't always tell a user from a page that takes the focus. #881 settles the keyboard for all windows of modules, and with it these limits:

- A page can still take the focus while the pointer rests on it, when the user used touch last, and right at a Tab.
- A screen reader can move the focus into the page without Tab and without the pointer. That looks like a page that takes it, so the dialog takes the focus back. Tab does work.
- The same goes for a user who goes from the mouse to touch with the first tap in the page. After a tap anywhere else in the app it works.
- The page in the window of a module has no such check.

A page that didn't load, that the dialog closed or whose module crashed leaves its room as it is. The settings with `form = false` then show in that room, below the message on what is wrong, so the user can still reach them and nothing moves. A page that hangs never says that it fails, so they also show when it is still loading after 10 seconds. The message has its place at the top from the start. When the page comes after all, it takes its room back.

### A module opens a dialog of the app, one at a time

A page in a window can ask the app for a dialog over that window (#880): a question with two buttons, or a dialog with a page of the module in it. The page is again the same frame in the same sandbox. Around it is the same dialog as around the page for the settings (`PageDialog.svelte`), so what is above about the focus and Escape goes for both. This one has no Save of the app, so the app asks before it closes on something unsaved. That question is of the app, and "Close anyway" always works. The page gets as little as the one for the settings does. In place of the settings it has the value that the window gave along, and it can give one back.

Such a dialog is in front of all windows and takes the keyboard. This keeps it from getting in the way of the user (`page-dialogs.svelte.ts`):

- There is one at a time for a window. The dialog with its settings counts too.
- It only opens for the window that the user works in, and never while `document.hidden` is true, as in WebKitGTK when the app is minimized. The page of a window that isn't shown is gone, so that one can't ask at all.
- The X and "Close anyway" always work with the mouse. Escape works unless the page takes it, because a page that has the keyboard can keep every key from the app, Tab too. The page in the window can do that already, and the dialog only gets the keyboard while the user works there. #881 adds a way out by keyboard that no page can take.
- After the user closed one, the next one waits for 2 seconds, or until the user presses in the page. The app checks that press itself, as it does for a drag of songs. It can't check a key, and it can miss a press: it only sees one while the button is down, and the message about it can come after that. So the next one waits and isn't refused, or a quick press on a busy computer would do nothing.
- There is one a second at most, however the last one closed, unless the user pressed the button of a question. A module could otherwise replace its dialog all the time, and there would be no X to press.
- It dims and blocks its own window only. The user can always go elsewhere, and then no new one opens.
- It goes when the page that opened it does: when the module stops, crashes, gets another package or opens its page again.
- The title starts with the name from the manifest and the id is above it, both from the app. All texts are plain text with a length limit. Characters that nobody sees are left out, by the rule that refuses them in a manifest: a song title can have them, and its author isn't the one of the module. A text of which nothing is left is refused. The direction of the title doesn't move the name.

A module can still take the focus back to its window after the user went elsewhere, once the user has clicked in it. It is then the window that the user works in, as far as the app can tell. #881 settles that for all windows.

The app gives the frame the focus once the page has loaded, as typing at once is what most dialogs are for. It doesn't when the user has gone to another window since, or when the dialog comes right after a question: there the user was at work in the app and not in the page. The focus then stays on the part of the app around the page, where Tab and Escape work. In WebKitGTK that is the frame as a whole: it ignores a `focus()` in a page that the user did nothing in yet, also when the frame has the focus. So the script of the host gives it to a control at the first key. Enter does nothing else then, or it would press a button that never showed the focus. WebKitGTK also takes the focus off a control when another page gets it. When the dialog closes, that script puts it back on the control that opened it.

### The windows of the app stay on the app

They open one page, that of the app, and no new window. The sandbox already keeps a module from doing either, but a user can drag a link out of a module and drop it on a window. On Windows and macOS we don't know yet what the webview does with that. So:

- The page of the app refuses links that are dropped on it.
- A window refuses every address but the page of the app (`navigation.rs`): the network, the other files of the app, and the files of a module. A picture of a module could look like the app.
- On Linux and macOS wry asks about frames and windows alike and doesn't say which. So the page of a module, or the error in its place, gets past that check. On Linux, WebKitGTK does say it once the answer is there, and we refuse it then. On macOS the script of the host goes back to the app at once, and doesn't import the module.
- A page of the app that the webview brings back loads again, so it never shows an old state.
- The host tells a pop-out which module it is for, with a script before the page. It is not in the URL, or a link could turn the window of the app into a pop-out.

What stays possible: a link to the page of the app itself reloads that page.

### WebKitGTK has both link switches off

This needs WebKitGTK 2.42 or newer.

### A module that floods or hangs the app is stopped

The audio is not in the process of the page, so it goes on when a page hangs. A flood is worse. WebKit queues what a frame sends in the process of the app, where the audio is, and nothing of ours comes before that queue. In the end the system has no memory left and can stop the app while it is on air.

I measured what a frame can do in a small page of its own with WebKitGTK 2.52.6. Every flood had a fixed size, and the numbers are the most that I saw in one run:

| What the frame does                           | The app | The web process                    | How late the page answers |
| --------------------------------------------- | ------- | ---------------------------------- | ------------------------- |
| Nothing                                       | 196 MB  | 162 MB                             | At once                   |
| An endless loop                               | 196 MB  | 165 MB                             | Not until the loop ends   |
| 600 MB of messages to the `ipc` handler       | 841 MB  | 483 MB                             | 4.6 s                     |
| 60 MB of those messages every second, 8 times | 281 MB  | 216 MB                             | At once                   |
| 200,000 requests for a file that isn't there  | 502 MB  | 1,923 MB                           | 11 s                      |
| 100,000 new values for `location.hash`        | 392 MB  | 364 MB                             | 2.4 s                     |
| 300 MB of `postMessage` to the page around it | 196 MB  | 1,273 MB                           | 0.3 s                     |
| 600 MB of blobs                               | 196 MB  | 936 MB, and 654 MB for the network | 0.2 s                     |

They differ a lot between runs. On a busy computer the bursts of messages took the app to 802 MB, and the page still answered in between. So a check on the answers alone is not enough, and the memory counts as well.

When the web process ends, the app has its memory back in about a second.

`page_watch.rs` looks once a second, only while the page of a module is open. It asks every page of the app how its frames do, reads the memory of the app, and reads the memory and CPU time of the web processes from `/proc`.

| What it sees                                                                | What it does                                                    |
| --------------------------------------------------------------------------- | --------------------------------------------------------------- |
| A page is 4 answers behind, and the web processes computed 3 s in that time | Stops the module                                                |
| It is 8 answers behind, and they computed 7 s                               | Ends the web process and opens the page again                   |
| A page lost every question for 3 s                                          | The same, and stops the module if that is not done yet          |
| A module is past its limit on requests                                      | Stops the module                                                |
| The app grew by 1 GB, or a web process is larger than 2 GB                  | Stops the module, ends the web process and opens the page again |

A module that is stopped stays stopped until the user presses "Load again". Its window says why.

In the real app a module in an endless loop was stopped after 4 to 5 seconds. One that kept sending requests was stopped after 1 to 3 seconds, and the app grew by 65 to 100 MB.

The CPU time is there against false alarms. A second without an answer only counts when the web processes computed for a quarter of it. A page that is silent while nothing computes doesn't hang: a debugger holds it, the laptop slept, or the computer is busy with something else. `module-floods.e2e.ts` holds the web process for 15 seconds with `SIGSTOP`, and puts it on one core with 12 busy processes. In both cases nothing is stopped.

Three more things belong to this on Linux:

- `JSC_watchdog=5000`. The app starts itself with this variable, like it does for the DMABUF renderer. WebKit then cuts off a script that computes for 5 seconds without a pause. So the page of the app stays, and only the module goes. It holds for the scripts of the app too, and none of them come near it.
- The `ipc` handler is gone. wry adds it to every window, but Tauri has a protocol of its own for commands and only uses the handler when that fails. Without it a module has no message to flood the app with.
- After WebKit cuts a script off, it can throw away everything that the host had the page run during the loop: 151 of 151 calls in one test. The update of the store that was among them is never acknowledged, so the host would send no more. The question of the watch gets lost with it, and that comes back without a result. The watch then tells the page to subscribe again. Once in a while only the update gets lost, and every question still has its answer. So the watch tells it as well to a page that was silent for 2.5 seconds of CPU time. The answer of the host to a command can get lost too. The page of the app opens no module before the host knows whose turn it is, so it starts that turn again. A lost question is no answer. A module can start its next loop right after every cut, from a timer. Its page is only back when it answers without the frame of the module that was stopped, and until then the watch keeps counting towards the end of the web process.
- The cut can also leave the page in a state where it loses everything that the host has it run, for as long as nothing of the page itself runs. I measured that when the loop was in a promise or at the top level of a module. A timer or an animation ends it. In the main window the clock of the status bar does, and a pop-out has nothing like that: its page stayed dead while it computed nothing. After 3 seconds with nothing but lost questions the watch ends the web process as well. A page that is slow or held doesn't lose a question, it leaves it open.
- In that same state a message can crash the web process: WebKitGTK 2.52.6 ends itself when it delivers one, on a port (`MessagePort.cpp:304`) or with `window.postMessage` (`LocalDOMWindow.cpp:1013`). In a small page of its own that happened in 22 of 25 loops in a promise, with messages on their way all the time. After a loop in a timer it never did. The page of the app is in the same process, so it goes too, and the watch opens it again after the 3 seconds.

A web process can crash for any other reason too, such as a lack of memory. When there are modules in its page, the watch does the same: after 3 seconds with nothing but lost questions it stops those that can have done it, and opens the page again. A page without modules is not watched, and one that has not begun to load has none in it yet. The app opens such a page again at once (`page_start.rs`, #973). When it crashes a second time within 10 seconds, that takes 3 minutes.

#### Which module it was

WebKit doesn't tell which frame hangs, because all of them run on the thread of the page. Most modules that hang do it from the start. So the page of the app opens the pages of modules one at a time. Before each one it tells the host which window has its turn (`module_opening`), and it says so again when the module has loaded. When a page hangs in between, it was that module, and only that one stops.

A module can say itself that it has loaded, and hang right after that. So every module whose turn ended in the last 5 seconds counts as well. The seconds in which the page doesn't answer are not counted, because it can't end a turn then. A flood of requests or memory takes longer to notice, so there the turns say nothing, and all modules that can be it stop.

The host can't tell this from the requests it gets. A module can take its own frame to the page of another module, stop that, and then hang. The other module would get the blame. That is also why all modules share the limit on pages, and past that one any module in the page can be it. Everything else counts for the module whose id is in the path. The path is decoded first, because WebKit does the same before it looks at the policy. A frame that opens a page sends `Upgrade-Insecure-Requests` and no `Origin`. A script can add the first, but its request then has an `Origin` too. I measured that in WebKitGTK, and the source of Chromium does the same.

When no module opened lately, any module in that page can be the one. Then all of them stop, and their windows say that it isn't clear which one it was. A module in a pop-out has a web process of its own, so it is always clear there.

A web process per module would solve this. WebKitGTK has a feature for it (`SiteIsolation`, status "unstable"). With `SiteIsolationSharedProcess` the page of the app did keep answering, but the frame stayed blank. The other way is an extension of the web process, a small native library next to the app that sets a time limit per frame. That is not built.

#### Too much memory

Nothing says which page a web process belongs to. A pop-out only has its module in it, and the page of the app has everything. So when a web process is too large, the pop-outs end first. The page of the app ends when a web process is still too large 4 seconds later, or at once when there is no pop-out. A pop-out that did nothing wrong can go too, and its window then says that it isn't clear which module it was.

When the app itself grew, the page that is behind with its answers is the one, because the answers wait behind the requests.

#### What each system offers

|                                          | Linux | Windows                                        | macOS                             |
| ---------------------------------------- | ----- | ---------------------------------------------- | --------------------------------- |
| Limit on requests                        | Yes   | Yes                                            | Yes                               |
| Memory of the app                        | Yes   | Yes                                            | Yes                               |
| Memory and CPU time of the web processes | Yes   | No                                             | No                                |
| A frame that hangs                       | Yes   | Yes, if WebView2 gives it a process of its own | No                                |
| End the web process                      | Yes   | No, closing the frame has to do it             | No public call in WKWebView       |
| Without the `ipc` handler                | Yes   | Not needed, see above                          | No, Tauri uses it as its fallback |

On Windows and macOS this is from the docs and the source. The watch never blames a silent page there, because it can't see whether that page computes. On Windows the page of the app asks its frames itself, and tells the watch which one is silent.

## Consequences

- A module has no `localStorage`, no IndexedDB and no cookies. It keeps its data through hostApi, where the host can limit it and remove it.
- The app hears no keys, clicks or focus from inside a frame. The script of the host has to pass on what the app needs. For the hotkeys (#328, #331) that takes a `MessagePort` that the module can't get at, and a check of `isTrusted`. Without those a module could press a hotkey by itself. The port of hostApi can't be the one for that, because a module can send a port of its own in its place. The messages that are there now only change how the window of that module looks, so it gains nothing by sending them.
- The meters are on one canvas per window that the host owns (ADR 0004), and a module only says where they are (#864). See The meters of a module.
- Songs can be dragged between a frame and the rest of the page, but not to or from another window of the system. On Windows songs only come out of a frame with a mouse, not with a finger or a pen. A window that popped out can only drag within itself.
- `<input type="file">` works. The module gets the contents of what the user picks, and not the path.
- Taking a module out of `ModuleUis` stops new requests only. A frame that is open goes on with what it has, so the app closes it: `ModuleWindow.svelte` only has a frame while the instance of its window runs, and the host closes the pop-out windows of a module that is turned off or hidden.

## The meters of a module

The host draws them, and a module can't get at the canvas. There were two places for that canvas:

1. Over the pages. It is simple, but then the meters are on top of everything: the menus and dialogs of the module, the messages of the app, and the windows in front. The host would have to know all of those and leave them out.
2. Under the pages. The page of a module has no background of its own, so a canvas behind it shows through, and what the module draws is in front without anyone doing something for it.

I took the second one. The window of a module has a background, so the host leaves a hole in that at each meter, and in the windows behind it. The canvas has the color of the window there, and the meter. The code is in `apps/desktop/ui/src/meters/`, and `WindowManager.svelte` has the holes.

- The page tells its meters and their places over the port of hostApi. An `IntersectionObserver` gives the place and the part of it that shows, also in a list that scrolls. That costs 1 to 2 % of a core for 8 pages.
- The host subscribes to the interface for the page, with the same call as `hostApi.state.subscribe`. So Rust says whether the module may read it, and the meters stop with the module.
- The host refuses a number past 2^25 pixels, which is where browsers stop laying out. With larger ones a drawing loop never ended, and that hung the window. It also clips each meter to the frame of its page. A page can have 32 meters, and together they can't cover more pixels than the page has. A hostile page can draw a meter anywhere in its own window, and nowhere else.
- The meters are drawn at most 30 times a second, and only when one changed by more than 0.1 dB, moved, or has a peak marker that falls. The one exception is a window that the user moves: its meters go along with every frame.
- An element with a background hides the meter in it. The SDK warns about that in the console.

Measured with WebKitGTK 2.52.6 in a headless KWin, a debug build with DMABUF off (the default). There were 8 module windows, each with a meter of 40 by 150 pixels of a deck that plays. The CPU is in % of one core, and each number is the median of 5 runs of 5 seconds:

| What draws the meters         | 1280x800, webview | 1280x800, app | 3800x1400, webview | 3800x1400, app |
| ----------------------------- | ----------------- | ------------- | ------------------ | -------------- |
| No meters                     | 11.8              | 23.8          | 14.0               | 45.8           |
| HTML in each page             | 27.6              | 35.4          | 35.8               | 71.8           |
| A canvas in each page         | 25.2              | 35.0          | 30.8               | 68.8           |
| The canvas of the host        | 27.0              | 33.6          | 33.4               | 66.6           |
| The same, with a silent meter | 16.6              | 31.0          | 19.6               | 53.8           |

- On Linux it makes no real difference who draws. The reason for one canvas is macOS (ADR 0004), and I couldn't measure that again.
- 95 % of the animation frames of the app came within 16 to 17 ms at 1280x800 in every case. At 3800x1400 that was 24 ms with the canvas of the host, 17 ms without meters and 16 ms with HTML. Drawing 8 meters takes 1 ms.
- The webview copies the whole canvas for each frame. At first the canvas had the size of the window, and at 3800x1400 the webview then used 39.2 % (one run). Now it is as large as the box around the meters. Clearing all of it for each frame cost far more: 33 % instead of 8 % in a first test. So only the meters that changed are drawn again.

## Known limits

- On macOS an endless loop in a module holds the page of the app until the user quits. The audio goes on. WKWebView only has a private call to end its web process (`_killWebContentProcess`).
- On macOS a module can still flood the `ipc` handler. The app stops it when it has grown by 1 GB. The queue only goes when the page takes it or the app quits.
- When one module of several in a page hangs after it loaded, the others stop too.
- A module can see how many frames there are. One that waits until another module opens, and hangs right then, stays out of the blame that time.

## Not measured

`module-ui.e2e.ts` runs a hostile module in the real app on Linux, docked and popped out. We can't run that on Windows and macOS yet. Drags are the only part that I measured there. Check these on a real machine before modules of others can be installed there:

- WebView2: a call through `__TAURI_INTERNALS__` in the frame is refused, also when Tauri falls back to `postMessage`. I only tried two commands there: `settings_set` changed nothing, and `module_drag_input` got no answer in 5 seconds.
- WebView2: messages from a frame without files don't reach the listeners of the app. With a file they don't (#833).
- WebView2: `preconnect` and `dns-prefetch`. I found no switch for them.
- WebView2: WebRTC. Our policy doesn't stop it. WebKitGTK here has no WebRTC. Chrome 152 has a [`Connection-Allowlist`](https://developer.chrome.com/blog/connection-allowlist-announcement) header that blocks WebRTC by default, so try that first.
- WebView2: whether a frame can take the focus from a text field of the app, and what a link does that is dropped on a frame. A module gets the contents of a file that is dropped on it, and not the path (#833).
- WebView2 and WKWebView: a web link from a module that is dropped on the app, and on the module itself. An address that a module puts in a drag does nothing when it is dropped on the app (#833).
- WebView2 and WKWebView: what a flood does there, and whether the app stops it.
- WebView2: whether a frame of a module has a process of its own, and the page of the app goes on while it hangs.
- WebView2: that F5, Ctrl+P, Ctrl+F and the zoom keys do nothing in a module that has the focus, and copy, paste and undo do.
- WKWebView: all of it. Start with the sandbox and the policy on a custom protocol, then `preconnect` and `dns-prefetch`.
