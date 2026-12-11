// Windows test driver for the SPK-05 drag probes: real mouse input through SendInput, and a
// real OLE file drag from a shell data object, the same kind Explorer starts.
//
//   spk05-input place <window title> <x> <y> <width> <height>
//   spk05-input drag <window title> <x> <y> <window title> <x> <y>
//   spk05-input drop-file <window title> <x> <y> <path>
//
// place takes screen pixels; drag and drop-file take CSS pixels in the window's client area.

#[cfg(not(windows))]
fn main() {
    eprintln!("spk05-input only runs on Windows");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let outcome = unsafe { windows_input::run(&arguments) };
    if let Err(err) = outcome {
        eprintln!("spk05-input {arguments:?}: {err}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod windows_input {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{
        DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_INVALIDARG, POINT, S_OK,
    };
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{IBindCtx, IDataObject};
    use windows::Win32::System::Ole::{
        DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, IDropSource, IDropSource_Impl, OleInitialize,
    };
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
    };
    use windows::Win32::UI::Shell::{
        BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, FindWindowW, GetSystemMetrics, MSG,
        PM_REMOVE, PeekMessageW, SM_CXSCREEN, SM_CYSCREEN, SWP_NOZORDER, SetForegroundWindow,
        SetWindowPos, TranslateMessage, WS_BORDER, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };
    use windows_core::{BOOL, Error, HRESULT, HSTRING, PCWSTR, Result, implement};

    pub unsafe fn run(arguments: &[&str]) -> Result<()> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            match arguments {
                ["place", title, x, y, width, height] => {
                    let number = |value: &str| value.parse::<i32>().unwrap_or(0);
                    let window = FindWindowW(PCWSTR::null(), &HSTRING::from(*title))?;
                    let (x, y, width, height) =
                        (number(x), number(y), number(width), number(height));
                    SetWindowPos(window, None, x, y, width, height, SWP_NOZORDER)
                }
                ["drag", from_title, from_x, from_y, to_title, to_x, to_y] => {
                    let from = screen_point(from_title, from_x, from_y)?;
                    let to = screen_point(to_title, to_x, to_y)?;
                    println!("drag {from:?} -> {to:?}");
                    mouse(MOUSEEVENTF_MOVE, from);
                    thread::sleep(Duration::from_millis(200));
                    mouse(MOUSEEVENTF_LEFTDOWN, from);
                    thread::sleep(Duration::from_millis(200));
                    glide(from, to);
                    thread::sleep(Duration::from_millis(300));
                    mouse(MOUSEEVENTF_LEFTUP, to);
                    thread::sleep(Duration::from_millis(1000));
                    Ok(())
                }
                ["drop-file", to_title, to_x, to_y, path] => {
                    drop_file(screen_point(to_title, to_x, to_y)?, path)
                }
                _ => Err(Error::new(
                    E_INVALIDARG,
                    "unknown command, see the top of the file",
                )),
            }
        }
    }

    unsafe fn screen_point(title: &str, x: &str, y: &str) -> Result<(i32, i32)> {
        unsafe {
            let window = FindWindowW(PCWSTR::null(), &HSTRING::from(title))?;
            let scale = GetDpiForWindow(window) as f64 / 96.0;
            let parse = |value: &str| (value.parse::<f64>().unwrap_or(0.0) * scale).round() as i32;
            let mut point = POINT {
                x: parse(x),
                y: parse(y),
            };
            let _ = ClientToScreen(window, &mut point);
            Ok((point.x, point.y))
        }
    }

    unsafe fn mouse(flags: MOUSE_EVENT_FLAGS, (x, y): (i32, i32)) {
        unsafe {
            let width = GetSystemMetrics(SM_CXSCREEN).max(2);
            let height = GetSystemMetrics(SM_CYSCREEN).max(2);
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: x * 65535 / (width - 1),
                        dy: y * 65535 / (height - 1),
                        mouseData: 0,
                        dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            SendInput(&[input], size_of::<INPUT>() as i32);
        }
    }

    unsafe fn glide(from: (i32, i32), to: (i32, i32)) {
        for step in 1..=20 {
            let point = (
                from.0 + (to.0 - from.0) * step / 20,
                from.1 + (to.1 - from.1) * step / 20,
            );
            unsafe { mouse(MOUSEEVENTF_MOVE, point) };
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Drags `path` like Explorer does: a shell data object for the file and OLE's DoDragDrop
    /// (through SHDoDragDrop), started from a small window at the bottom right of the screen
    /// after a click on it. Without that click this process isn't in the foreground, DoDragDrop
    /// gets no mouse capture and the drag never moves. A second thread moves the pointer onto the
    /// target; the drop source drops once it is there.
    unsafe fn drop_file(to: (i32, i32), path: &str) -> Result<()> {
        unsafe {
            OleInitialize(None)?;
            let item: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(path), None::<&IBindCtx>)?;
            let data: IDataObject = item.BindToHandler(None::<&IBindCtx>, &BHID_DataObject)?;
            let start = (
                GetSystemMetrics(SM_CXSCREEN) - 100,
                GetSystemMetrics(SM_CYSCREEN) - 140,
            );
            let source_window = CreateWindowExW(
                WS_EX_TOPMOST,
                &HSTRING::from("STATIC"),
                &HSTRING::from("spk05 file"),
                WS_POPUP | WS_VISIBLE | WS_BORDER,
                start.0 - 40,
                start.1 - 20,
                80,
                40,
                None,
                None,
                None,
                None,
            )?;
            pump_messages();
            mouse(MOUSEEVENTF_MOVE, start);
            mouse(MOUSEEVENTF_LEFTDOWN, start);
            mouse(MOUSEEVENTF_LEFTUP, start);
            thread::sleep(Duration::from_millis(300));
            pump_messages();
            let foreground = SetForegroundWindow(source_window).as_bool();
            mouse(MOUSEEVENTF_LEFTDOWN, start);
            thread::sleep(Duration::from_millis(100));
            pump_messages();
            let arrived = Arc::new(AtomicBool::new(false));
            let source: IDropSource = ScriptedDropSource {
                arrived: arrived.clone(),
            }
            .into();
            let mover = thread::spawn(move || {
                thread::sleep(Duration::from_millis(500));
                glide(start, to);
                thread::sleep(Duration::from_millis(500));
                arrived.store(true, Ordering::SeqCst);
                // DoDragDrop asks the drop source again on the next mouse message.
                mouse(MOUSEEVENTF_MOVE, (to.0 + 1, to.1));
                thread::sleep(Duration::from_millis(50));
                mouse(MOUSEEVENTF_LEFTUP, to);
            });
            eprintln!("drop-file {path}: drag starts, foreground {foreground}");
            let effect = SHDoDragDrop(
                Some(source_window),
                &data,
                &source,
                DROPEFFECT_COPY | DROPEFFECT_LINK,
            );
            let _ = mover.join();
            println!("drop-file {path} at {to:?}: {effect:?}");
            thread::sleep(Duration::from_millis(1000));
            let _ = DestroyWindow(source_window);
            Ok(())
        }
    }

    unsafe fn pump_messages() {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    #[implement(IDropSource)]
    struct ScriptedDropSource {
        arrived: Arc<AtomicBool>,
    }

    impl IDropSource_Impl for ScriptedDropSource_Impl {
        fn QueryContinueDrag(&self, escape_pressed: BOOL, _keys: MODIFIERKEYS_FLAGS) -> HRESULT {
            if escape_pressed.as_bool() {
                DRAGDROP_S_CANCEL
            } else if self.arrived.load(Ordering::SeqCst) {
                DRAGDROP_S_DROP
            } else {
                S_OK
            }
        }

        fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }
}
