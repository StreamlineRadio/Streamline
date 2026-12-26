// Real input through the system, in screen pixels. Steps, one after the other:
//   place <title> <x> <y> <width> <height> | move <x> <y> <ms> | down | up | rdown | rup
//   key+ <name> | key- <name> | wait <ms> | swap <on|off>
//   look <label>: what is under the pointer, and which window has the mouse
//   touch <x> <y> <x> <y> | pen <x> <y> <x> <y>
#![allow(unused_must_use)]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    use std::thread::sleep;
    use std::time::Duration;
    use windows::Win32::Devices::Display::*;
    use windows::Win32::Foundation::{HWND, LPARAM, POINT};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Controls::*;
    use windows::Win32::UI::HiDpi::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::Input::Pointer::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, HSTRING, PCWSTR};

    fn class_of(window: HWND) -> String {
        let mut name = [0u16; 128];
        let length = unsafe { GetClassNameW(window, &mut name) };
        String::from_utf16_lossy(&name[..length as usize])
    }
    fn describe(window: HWND, app: HWND) -> String {
        if window.is_invalid() {
            return "nothing".to_owned();
        }
        let root = unsafe { GetAncestor(window, GA_ROOT) };
        let owner = unsafe { GetAncestor(window, GA_ROOTOWNER) };
        let of = |other: HWND| if other == app { "APP".to_owned() } else { class_of(other) };
        format!("{} (root {}, owner {})", class_of(window), of(root), of(owner))
    }
    unsafe extern "system" fn find_input(window: HWND, found: LPARAM) -> BOOL {
        if class_of(window) == "Chrome_WidgetWin_1" {
            unsafe { *(found.0 as *mut HWND) = window };
        }
        true.into()
    }
    fn look(label: &str, at: (i32, i32)) {
        let app = unsafe { FindWindowW(PCWSTR::null(), &HSTRING::from("Streamline")) }.unwrap_or_default();
        let mut webview = HWND::default();
        let _ = unsafe { EnumChildWindows(Some(app), Some(find_input), LPARAM(&mut webview as *mut _ as isize)) };
        let capture = |window: HWND| {
            let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
            let thread = unsafe { GetWindowThreadProcessId(window, None) };
            match unsafe { GetGUIThreadInfo(thread, &mut info) } {
                Ok(()) => format!("{} flags {}", describe(info.hwndCapture, app), info.flags.0),
                Err(err) => format!("unknown: {err}"),
            }
        };
        let under = unsafe { WindowFromPoint(POINT { x: at.0, y: at.1 }) };
        let button = unsafe { GetAsyncKeyState(VK_LBUTTON.0.into()) < 0 };
        println!(
            "{label}: button {button}, under {}, capture for the app {}, for the webview {}",
            describe(under, app),
            capture(app),
            capture(webview)
        );
    }

    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut next = arguments.iter();
    let wait = |ms: u64| sleep(Duration::from_millis(ms));
    let send = |input: INPUT| unsafe {
        assert_eq!(SendInput(&[input], size_of::<INPUT>() as i32), 1);
    };
    let mouse = |flags: MOUSE_EVENT_FLAGS, (x, y): (i32, i32)| {
        let (width, height) =
            unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        // Rounded up, or the pointer ends one pixel before it.
        send(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: (x * 65536 + width - 1) / width,
                    dy: (y * 65536 + height - 1) / height,
                    dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                    ..Default::default()
                },
            },
        });
    };
    let key = |name: &str, flags: KEYBD_EVENT_FLAGS| {
        send(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: match name {
                        "shift" => VK_LSHIFT,
                        "ctrl" => VK_LCONTROL,
                        "alt" => VK_LMENU,
                        "escape" => VK_ESCAPE,
                        _ => panic!("no key {name}"),
                    },
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        });
    };
    let contact = |device: HSYNTHETICPOINTERDEVICE, kind: POINTER_INPUT_TYPE, flags: POINTER_FLAGS, (x, y): (i32, i32)| {
        let pointer = POINTER_INFO {
            pointerType: kind,
            pointerId: 1,
            pointerFlags: flags,
            ptPixelLocation: POINT { x, y },
            ..Default::default()
        };
        let info = POINTER_TYPE_INFO {
            r#type: kind,
            Anonymous: if kind == PT_PEN {
                POINTER_TYPE_INFO_0 {
                    penInfo: POINTER_PEN_INFO {
                        pointerInfo: pointer,
                        penMask: PEN_MASK_PRESSURE,
                        pressure: 512,
                        ..Default::default()
                    },
                }
            } else {
                POINTER_TYPE_INFO_0 {
                    touchInfo: POINTER_TOUCH_INFO {
                        pointerInfo: pointer,
                        ..Default::default()
                    },
                }
            },
        };
        if let Err(err) = unsafe { InjectSyntheticPointerInput(device, &[info]) } {
            println!("cannot inject {kind:?} {flags:?}: {err}");
        }
    };
    let is_down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0.into()) < 0 };
    let cursor = || {
        let mut at = POINT::default();
        unsafe { GetCursorPos(&mut at) }.unwrap();
        (at.x, at.y)
    };

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut at = cursor();
    while let Some(step) = next.next() {
        let mut number = || next.next().unwrap().parse::<i32>().unwrap();
        match step.as_str() {
            "move" => {
                let (from, to, ms) = (at, (number(), number()), number());
                let steps = (ms / 16).max(1);
                for step in 1..=steps {
                    let along = |a: i32, b: i32| a + (b - a) * step / steps;
                    at = (along(from.0, to.0), along(from.1, to.1));
                    mouse(MOUSEEVENTF_MOVE, at);
                    wait(if ms == 0 { 0 } else { 15 });
                }
            }
            "down" => mouse(MOUSEEVENTF_LEFTDOWN, at),
            "up" => mouse(MOUSEEVENTF_LEFTUP, at),
            "rdown" => mouse(MOUSEEVENTF_RIGHTDOWN, at),
            "rup" => mouse(MOUSEEVENTF_RIGHTUP, at),
            "wait" => wait(number() as u64),
            "look" => look(next.next().unwrap(), at),
            "key+" => key(next.next().unwrap(), KEYBD_EVENT_FLAGS(0)),
            "key-" => key(next.next().unwrap(), KEYEVENTF_KEYUP),
            "swap" => unsafe {
                SwapMouseButton(next.next().unwrap() == "on");
            },
            "place" => unsafe {
                let title = next.next().unwrap();
                let window = FindWindowW(PCWSTR::null(), &HSTRING::from(title)).unwrap();
                let mut number = || next.next().unwrap().parse::<i32>().unwrap();
                SetWindowPos(window, None, number(), number(), number(), number(), SWP_NOZORDER)
                    .unwrap();
            },
            // The terminal of the runner comes to the front when something is pressed on it.
            "minimize" => unsafe {
                let class = HSTRING::from(next.next().expect("a class"));
                let mut window = Default::default();
                while let Ok(found) = FindWindowExW(None, Some(window), PCWSTR(class.as_ptr()), None) {
                    window = found;
                    if IsWindowVisible(window).as_bool() {
                        println!("minimized: {:?}", ShowWindow(window, SW_SHOWMINNOACTIVE));
                    }
                }
            },
            "resolution" => unsafe {
                let mode = DEVMODEW {
                    dmSize: size_of::<DEVMODEW>() as u16,
                    dmPelsWidth: number() as u32,
                    dmPelsHeight: number() as u32,
                    dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
                    ..Default::default()
                };
                println!("resolution: {:?}", ChangeDisplaySettingsW(Some(&mode), CDS_TYPE(0)));
            },
            // What the settings app calls. The number counts steps from the scale that Windows advises.
            "dpi" => unsafe {
                let steps = number();
                let (mut paths, mut modes) = (vec![DISPLAYCONFIG_PATH_INFO::default(); 16], vec![DISPLAYCONFIG_MODE_INFO::default(); 16]);
                let (mut path_count, mut mode_count) = (16, 16);
                println!("displays: {:?}", QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut path_count, paths.as_mut_ptr(), &mut mode_count, modes.as_mut_ptr(), None));
                #[repr(C)]
                struct SetScale {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
                    steps: i32,
                }
                let mut set = SetScale {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(-4),
                        size: size_of::<SetScale>() as u32,
                        adapterId: paths[0].sourceInfo.adapterId,
                        id: paths[0].sourceInfo.id,
                    },
                    steps,
                };
                println!("scale: {:?}", DisplayConfigSetDeviceInfo(&mut set.header as *mut _));
            },
            "touch" | "pen" => {
                let kind = if step == "pen" { PT_PEN } else { PT_TOUCH };
                let (from, to) = ((number(), number()), (number(), number()));
                let device = match unsafe { CreateSyntheticPointerDevice(kind, 1, POINTER_FEEDBACK_NONE) } {
                    Ok(device) => device,
                    Err(err) => return println!("no {step} here: {err}"),
                };
                let held = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
                if kind == PT_PEN {
                    contact(device, kind, POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE, from);
                    wait(100);
                }
                contact(device, kind, held | POINTER_FLAG_DOWN, from);
                wait(100);
                for step in 1..=20 {
                    let along = |a: i32, b: i32| a + (b - a) * step / 20;
                    contact(device, kind, held | POINTER_FLAG_UPDATE, (along(from.0, to.0), along(from.1, to.1)));
                    wait(20);
                    if step == 10 {
                        println!(
                            "halfway: left button {} right button {} cursor {:?}",
                            is_down(VK_LBUTTON), is_down(VK_RBUTTON), cursor()
                        );
                    }
                }
                contact(device, kind, POINTER_FLAG_UP, to);
                wait(100);
                unsafe { DestroySyntheticPointerDevice(device) };
            }
            _ => panic!("unknown step {step}"),
        }
    }
}
