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
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{E_INVALIDARG, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{IBindCtx, IDataObject};
    use windows::Win32::System::Ole::{
        IDropSource, OleInitialize, DROPEFFECT_COPY, DROPEFFECT_LINK,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEINPUT, MOUSE_EVENT_FLAGS,
    };
    use windows::Win32::UI::Shell::{
        BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetSystemMetrics, SetWindowPos, SM_CXSCREEN, SM_CYSCREEN, SWP_NOZORDER,
    };
    use windows_core::{Error, Result, HSTRING, PCWSTR};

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

    /// Holds the left button down on an empty spot of the desktop (bottom right, above the
    /// taskbar), starts a shell drag of
    /// `path` (SHDoDragDrop with the default drop source) and, from a second thread, moves the
    /// pointer onto the target and releases it there.
    unsafe fn drop_file(to: (i32, i32), path: &str) -> Result<()> {
        unsafe {
            OleInitialize(None)?;
            let item: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(path), None::<&IBindCtx>)?;
            let data: IDataObject = item.BindToHandler(None::<&IBindCtx>, &BHID_DataObject)?;
            let start = (
                GetSystemMetrics(SM_CXSCREEN) - 60,
                GetSystemMetrics(SM_CYSCREEN) - 120,
            );
            mouse(MOUSEEVENTF_MOVE, start);
            thread::sleep(Duration::from_millis(200));
            mouse(MOUSEEVENTF_LEFTDOWN, start);
            let mover = thread::spawn(move || {
                thread::sleep(Duration::from_millis(500));
                glide(start, to);
                thread::sleep(Duration::from_millis(500));
                mouse(MOUSEEVENTF_LEFTUP, to);
            });
            let effect = SHDoDragDrop(
                None,
                &data,
                None::<&IDropSource>,
                DROPEFFECT_COPY | DROPEFFECT_LINK,
            );
            let _ = mover.join();
            println!("drop-file {path} at {to:?}: {effect:?}");
            thread::sleep(Duration::from_millis(1000));
            Ok(())
        }
    }
}
