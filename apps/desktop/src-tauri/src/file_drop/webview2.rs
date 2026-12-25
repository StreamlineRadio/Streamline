//! File drops on Windows. Tauri's own drag-drop handler blocks HTML5 drag and drop in WebView2, so
//! it is off there and only the page hears of a drag. The page posts where the files are
//! (`webview2-file-drag.ts` in the UI), and at the drop hands over the dropped `File` objects. It
//! can't see their paths, and WebView2 only tells them to the app. This can go once Tauri has the
//! paths without its handler (tauri-apps/tauri#15861).

use std::path::PathBuf;

use serde::Deserialize;
use tauri::Url;

use super::{DroppedFiles, Kinds, files_and_folders};

/// What the page posts. The positions are in CSS pixels.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "fileDrag", rename_all = "lowercase")]
enum Message {
    Over { x: f64, y: f64, dragged: Kinds },
    Left,
    Dropped { x: f64, y: f64, shift: bool },
}

/// The message in `text`, posted by the page at `source`. `None` for a page that is not the app's
/// own, and for the other messages of a page, such as a Tauri command.
fn read_message(source: &str, text: &str, app_origins: &[String]) -> Option<Message> {
    let origin = Url::parse(source).ok()?.origin().ascii_serialization();
    app_origins
        .contains(&origin)
        .then(|| serde_json::from_str(text).ok())?
}

impl DroppedFiles {
    /// `paths` has the paths of the dropped files, and is empty for the other messages.
    fn take(&self, message: Message, paths: &[PathBuf]) {
        match message {
            Message::Over { x, y, dragged } => {
                let mut drag = self.drag();
                drag.at = Some((x, y));
                drag.kinds = Some(dragged);
                self.publish(&drag);
            }
            Message::Left => self.left(),
            Message::Dropped { x, y, shift } => {
                self.dropped(files_and_folders(paths), x, y, shift);
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use host::listen;

#[cfg(target_os = "windows")]
mod host {
    use std::path::PathBuf;
    use std::sync::Arc;

    use tauri::{Runtime, WebviewWindow};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs,
        ICoreWebView2WebMessageReceivedEventArgs2,
    };
    use webview2_com::{WebMessageReceivedEventHandler, take_pwstr};
    use windows_core::{Interface, PWSTR, Result};

    use super::super::DroppedFiles;
    use super::{Message, read_message};

    /// Takes the file drags that the page in `window` passes on. Only pages of `app_origins` count.
    pub fn listen<R: Runtime>(
        window: &WebviewWindow<R>,
        dropped_files: Arc<DroppedFiles>,
        app_origins: Vec<String>,
    ) -> tauri::Result<()> {
        window.with_webview(move |platform_webview| {
            // SAFETY: the controller is live, as Tauri hands it to this closure.
            #[allow(unsafe_code)]
            let core_webview = unsafe { platform_webview.controller().CoreWebView2() };
            let listening =
                core_webview.and_then(|webview| add_listener(&webview, dropped_files, app_origins));
            if let Err(err) = listening {
                tracing::error!(%err, "cannot hear of file drags, a dropped file does nothing");
            }
        })
    }

    /// The listener lasts as long as the webview. Only the page of the window itself reaches it: a
    /// frame in the page has an event of its own.
    #[allow(unsafe_code)]
    fn add_listener(
        core_webview: &ICoreWebView2,
        dropped_files: Arc<DroppedFiles>,
        app_origins: Vec<String>,
    ) -> Result<()> {
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args
                && let Some(message) = read_message(&source(&args)?, &text(&args)?, &app_origins)
            {
                // A drop whose paths can't be read still ends the drag.
                let paths = match message {
                    Message::Dropped { .. } => paths(&args).unwrap_or_else(|err| {
                        tracing::error!(%err, "WebView2 did not say which files were dropped");
                        Vec::new()
                    }),
                    Message::Over { .. } | Message::Left => Vec::new(),
                };
                dropped_files.take(message, &paths);
            }
            Ok(())
        }));
        let mut registration_token = 0;
        // SAFETY: WebView2 keeps its own reference to the handler, and the token is a local that
        // outlives the call.
        unsafe { core_webview.add_WebMessageReceived(&handler, &mut registration_token) }
    }

    #[allow(unsafe_code)]
    fn source(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Result<String> {
        let mut source = PWSTR::null();
        // SAFETY: `source` is a local that outlives the call. `take_pwstr` frees the text.
        unsafe { args.Source(&mut source) }?;
        Ok(take_pwstr(source))
    }

    #[allow(unsafe_code)]
    fn text(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Result<String> {
        let mut text = PWSTR::null();
        // SAFETY: `text` is a local that outlives the call. `take_pwstr` frees the text.
        unsafe { args.TryGetWebMessageAsString(&mut text) }?;
        Ok(take_pwstr(text))
    }

    /// The paths of the `File` objects that came with the message. The page can't make them up:
    /// WebView2 knows them from the drop, and a `File` that the page made has none. Neither can a
    /// module hand one over by dragging: WebView2 marks a drag that a page starts, and gives no
    /// page the files in it.
    #[allow(unsafe_code)]
    fn paths(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Result<Vec<PathBuf>> {
        let args: ICoreWebView2WebMessageReceivedEventArgs2 = args.cast()?;
        let mut count = 0;
        // SAFETY: `args` is the live event argument, and `count` is a local that outlives the call.
        let objects = unsafe {
            let objects = args.AdditionalObjects()?;
            objects.Count(&mut count)?;
            objects
        };
        let mut paths = Vec::new();
        for index in 0..count {
            let mut path = PWSTR::null();
            // SAFETY: `index` is below the count, and `path` is a local that outlives the call.
            // `take_pwstr` frees the text.
            unsafe {
                objects
                    .GetValueAtIndex(index)?
                    .cast::<ICoreWebView2File>()?
                    .Path(&mut path)?;
            }
            paths.push(take_pwstr(path).into());
        }
        Ok(paths)
    }

    /// In a real WebView2, with drags that DevTools makes. Its browser part handles them like one
    /// from the system, so only the step from Explorer to WebView2 is not in here.
    #[cfg(test)]
    mod tests {
        use std::borrow::Cow;
        use std::path::Path;
        use std::sync::mpsc;
        use std::thread;
        use std::time::{Duration, Instant};

        use serde_json::{Value, json};
        use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage};
        use tauri::test::mock_context;
        use tauri::utils::assets::{AssetKey, AssetsIter, CspHash};
        use tauri::webview::PageLoadEvent;
        use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, Wry};
        use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
        use windows_core::HSTRING;

        use super::super::super::tests::over_in_store;
        use super::*;

        const WAIT: Duration = Duration::from_secs(60);
        const SHIFT: u32 = 8;

        /// Posts what `webview2-file-drag.ts` does.
        const PAGE: &str = r#"<!doctype html><body style="height: 100vh"><script>
            const dragged = { files: true, folders: true };
            const events = [];
            const over = (event) => {
                event.preventDefault();
                const { clientX: x, clientY: y } = event;
                events.push(`${event.type} ${x},${y}`);
                chrome.webview.postMessage(JSON.stringify({ fileDrag: 'over', x, y, dragged }));
            };
            window.addEventListener('dragenter', over);
            window.addEventListener('dragover', over);
            window.addEventListener('drop', (event) => {
                event.preventDefault();
                const { clientX: x, clientY: y, shiftKey: shift } = event;
                const message = JSON.stringify({ fileDrag: 'dropped', x, y, shift });
                chrome.webview.postMessageWithAdditionalObjects(message, event.dataTransfer.files);
            });
        </script></body>"#;

        struct OnePage;

        impl tauri::Assets<Wry> for OnePage {
            fn get(&self, _key: &AssetKey) -> Option<Cow<'_, [u8]>> {
                Some(Cow::Borrowed(PAGE.as_bytes()))
            }

            fn iter(&self) -> Box<AssetsIter<'_>> {
                Box::new(std::iter::empty())
            }

            fn csp_hashes(&self, _path: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
                Box::new(std::iter::empty())
            }
        }

        /// Opens the page in a window on a thread of its own, and hears of its drags.
        fn open_page(
            dropped_files: Arc<DroppedFiles>,
            data_directory: PathBuf,
        ) -> (WebviewWindow, thread::JoinHandle<i32>) {
            let (loaded, page) = mpsc::channel();
            let app_thread = thread::spawn(move || {
                tauri::Builder::default()
                    .any_thread()
                    .setup(move |app| {
                        let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                            .disable_drag_drop_handler()
                            .data_directory(data_directory)
                            .focused(false)
                            .on_page_load(move |window, payload| {
                                if payload.event() == PageLoadEvent::Finished {
                                    loaded.send(window).expect("the test waits for the page");
                                }
                            })
                            .build()?;
                        let app_origins = vec!["http://tauri.localhost".to_owned()];
                        Ok(listen(&window, dropped_files, app_origins)?)
                    })
                    .build(mock_context(OnePage))
                    .expect("the app builds")
                    .run_return(|_, _| {})
            });
            let window = page.recv_timeout(WAIT).expect("the page loads");
            (window, app_thread)
        }

        /// Calls DevTools, and returns its answer.
        #[allow(unsafe_code)]
        fn call_devtools(
            window: &WebviewWindow,
            method: &'static str,
            parameters: &Value,
        ) -> String {
            let parameters = HSTRING::from(parameters.to_string());
            let (done, answer) = mpsc::channel();
            window
                .with_webview(move |platform_webview| {
                    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                        move |result, json| {
                            done.send(result.map(|()| json))
                                .expect("the test waits for the answer");
                            Ok(())
                        },
                    ));
                    // SAFETY: the controller is live, the texts outlive the call, and WebView2
                    // keeps its own reference to the handler.
                    unsafe {
                        platform_webview
                            .controller()
                            .CoreWebView2()
                            .expect("the window has a webview")
                            .CallDevToolsProtocolMethod(
                                &HSTRING::from(method),
                                &parameters,
                                &handler,
                            )
                    }
                    .expect("DevTools takes the call");
                })
                .expect("the window is open");
            answer
                .recv_timeout(WAIT)
                .expect("DevTools answers")
                .unwrap_or_else(|err| panic!("{method} failed: {err}"))
        }

        fn cursor_gets_to(store: &Store, x: u32, y: u32) -> bool {
            let deadline = Instant::now() + WAIT;
            loop {
                let over = over_in_store(store);
                if (over["x"].as_f64(), over["y"].as_f64()) == (Some(x.into()), Some(y.into())) {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }

        fn next_drop(store: &Store, drop: impl FnOnce()) -> Value {
            let subscription = store.subscribe(QUEUE_CAPACITY);
            drop();
            tauri::async_runtime::block_on(async {
                let next = async {
                    loop {
                        for message in subscription.messages().await {
                            if let StoreMessage::Event { payload, .. } = message {
                                return payload;
                            }
                        }
                    }
                };
                tokio::time::timeout(WAIT, next).await
            })
            .expect("the app hears of the drop")
        }

        #[test]
        fn files_dragged_over_a_webview_and_dropped_there_come_with_their_place_and_paths() {
            let dir = tempfile::tempdir().unwrap();
            let (song, folder) = (dir.path().join("a.mp3"), dir.path().join("Pop"));
            std::fs::write(&song, b"audio").unwrap();
            std::fs::create_dir(&folder).unwrap();
            let webview_data = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::new(1));
            let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
            let (window, app_thread) =
                open_page(Arc::clone(&dropped), webview_data.path().to_path_buf());
            let drag = |step: &str, x: u32, y: u32, modifiers: u32| {
                let data = json!({"items": [], "files": [&song, &folder], "dragOperationsMask": 1});
                let parameters =
                    json!({"type": step, "x": x, "y": y, "data": data, "modifiers": modifiers});
                call_devtools(&window, "Input.dispatchDragEvent", &parameters);
            };
            let wait_for_cursor = |x: u32, y: u32| {
                if !cursor_gets_to(&store, x, y) {
                    let events = json!({"expression": "JSON.stringify(events)"});
                    let heard = call_devtools(&window, "Runtime.evaluate", &events);
                    panic!("the app does not hear of the cursor at {x},{y}, the page did: {heard}");
                }
            };

            drag("dragEnter", 10, 20, 0);
            wait_for_cursor(10, 20);
            drag("dragOver", 30, 40, 0);
            wait_for_cursor(30, 40);
            let payload = next_drop(&store, || drag("drop", 50, 60, SHIFT));

            assert_eq!(
                payload,
                json!({"paths": [&song, &folder], "x": 50.0, "y": 60.0, "shift": true})
            );
            assert!(dropped.contains(&song) && dropped.contains(&folder));
            assert_eq!(over_in_store(&store), Value::Null);

            // A file that the page makes up brings no path, whatever its name says. WebView2 throws on
            // an object it has no native form of, so the message may not even be posted.
            let made_up = r"C:\Windows\win.ini";
            let made_up_name = json!(made_up);
            let script = format!(
                "try {{
                    chrome.webview.postMessageWithAdditionalObjects(
                        JSON.stringify({{ fileDrag: 'dropped', x: 1, y: 2, shift: false }}),
                        [new File(['x'], {made_up_name})]
                    );
                }} catch {{}}
                chrome.webview.postMessage(
                    JSON.stringify({{ fileDrag: 'over', x: 70, y: 80, dragged }})
                );"
            );
            let answer = call_devtools(&window, "Runtime.evaluate", &json!({"expression": script}));
            assert!(!answer.contains("exceptionDetails"), "{answer}");
            wait_for_cursor(70, 80);
            assert!(!dropped.contains(Path::new(made_up)));
            assert!(dropped.contains(&song), "the last real drop still counts");

            window.app_handle().exit(0);
            app_thread.join().expect("the app ends");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{Value, json};
    use streamline_core::store::Store;

    use super::super::tests::{dropped_payload, over_in_store};
    use super::*;

    const APP_PAGE: &str = "http://tauri.localhost/index.html";
    #[cfg(windows)]
    const SONG: &str = r"C:\music\a.mp3";
    #[cfg(not(windows))]
    const SONG: &str = "/music/a.mp3";

    fn read(source: &str, message: &Value) -> Option<Message> {
        let app_origins = ["http://tauri.localhost".to_owned()];
        read_message(source, &message.to_string(), &app_origins)
    }

    fn over(x: f64, y: f64) -> Value {
        let dragged = json!({"files": true, "folders": false});
        json!({"fileDrag": "over", "x": x, "y": y, "dragged": dragged})
    }

    #[test]
    fn the_webview_hears_what_the_page_says_of_a_drag() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));

        for (x, y) in [(10.0, 20.0), (120.5, 80.0)] {
            dropped.take(read(APP_PAGE, &over(x, y)).unwrap(), &[]);
            assert_eq!(
                over_in_store(&store),
                json!({"x": x, "y": y, "dragged": {"files": true, "folders": false}})
            );
        }

        let left = read(APP_PAGE, &json!({"fileDrag": "left"})).unwrap();
        dropped.take(left, &[]);
        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn a_drop_ends_the_drag_and_has_the_place_and_shift_of_the_page() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));
        dropped.take(read(APP_PAGE, &over(1.0, 2.0)).unwrap(), &[]);
        let message = json!({"fileDrag": "dropped", "x": 40.5, "y": 30, "shift": true});

        let payload = dropped_payload(&store, || {
            dropped.take(read(APP_PAGE, &message).unwrap(), &[SONG.into()]);
        });

        assert_eq!(
            payload,
            Some(json!({"paths": [SONG], "x": 40.5, "y": 30.0, "shift": true}))
        );
        assert!(dropped.contains(SONG.as_ref()));
        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn what_has_no_path_on_the_disk_is_not_dropped() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));
        dropped.set(vec![SONG.into()]);
        dropped.take(read(APP_PAGE, &over(1.0, 2.0)).unwrap(), &[]);
        let message = json!({"fileDrag": "dropped", "x": 1, "y": 2, "shift": false});

        let payload = dropped_payload(&store, || {
            let paths = ["", "a.mp3", "https://example.com/a.mp3"].map(PathBuf::from);
            dropped.take(read(APP_PAGE, &message).unwrap(), &paths);
        });

        assert_eq!(payload, None);
        assert!(
            dropped.contains(SONG.as_ref()),
            "the drop before still counts"
        );
        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn only_a_page_of_the_app_is_heard() {
        let left = json!({"fileDrag": "left"});

        assert_eq!(read(APP_PAGE, &left), Some(Message::Left));
        for source in [
            "https://tauri.localhost/",
            "http://tauri.localhost.example.com/",
            "http://tauri.localhost:1420/",
            "https://example.com/http://tauri.localhost/",
            "file:///C:/music/page.html",
            "about:blank",
            "data:text/html,<p>",
            "",
        ] {
            assert_eq!(read(source, &left), None, "{source}");
        }
    }

    #[test]
    fn the_other_messages_of_a_page_are_not_about_a_drag() {
        for message in [
            json!("a Tauri command"),
            json!({"cmd": "app_version"}),
            json!({"fileDrag": "elsewhere"}),
            json!({"fileDrag": "over", "x": "1", "y": 2}),
            json!({"fileDrag": "dropped", "x": 1, "y": 2}),
            Value::Null,
        ] {
            assert_eq!(read(APP_PAGE, &message), None, "{message}");
        }
    }
}
