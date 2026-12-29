//! What the system says about the mouse and the keys right now, for drags of which the webview
//! hears too little.

use serde::Serialize;
use specta::Type;
use tauri::{Runtime, Window};

/// The keys that change what a drop does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Type)]
pub struct HeldKeys {
    pub shift: bool,
    /// Ctrl or Alt, which is Option on a Mac.
    pub copy: bool,
}

/// A place in a window, in physical pixels from the top left of what the webview fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
pub struct PointerPlace {
    pub x: i32,
    pub y: i32,
}

/// Whether [`held_keys`] is right whichever program has the focus. Under Wayland GDK only hears of
/// keys while a window of the app has it.
pub fn knows_held_keys() -> bool {
    #[cfg(target_os = "linux")]
    {
        use gtk::gdk::Display;
        use gtk::prelude::DisplayExtManual;

        gtk::is_initialized_main_thread()
            && Display::default().is_some_and(|display| display.backend().is_x11())
    }
    #[cfg(not(target_os = "linux"))]
    true
}

/// Only on the main thread: anywhere else, GTK says that nothing is held.
#[cfg(target_os = "linux")]
pub fn held_keys() -> HeldKeys {
    use gtk::gdk::{Display, Keymap, ModifierType};

    if !gtk::is_initialized_main_thread() {
        return HeldKeys::default();
    }
    let state = Display::default()
        .and_then(|display| Keymap::for_display(&display))
        .map_or(ModifierType::empty(), |keymap| {
            ModifierType::from_bits_truncate(keymap.modifier_state())
        });
    HeldKeys {
        shift: state.contains(ModifierType::SHIFT_MASK),
        copy: state.intersects(ModifierType::CONTROL_MASK | ModifierType::MOD1_MASK),
    }
}

#[cfg(target_os = "macos")]
pub fn held_keys() -> HeldKeys {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};

    let flags = NSEvent::modifierFlags_class();
    HeldKeys {
        shift: flags.contains(NSEventModifierFlags::Shift),
        copy: flags.intersects(NSEventModifierFlags::Control | NSEventModifierFlags::Option),
    }
}

#[cfg(target_os = "windows")]
pub fn held_keys() -> HeldKeys {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_MENU, VK_SHIFT};

    HeldKeys {
        shift: is_down(VK_SHIFT),
        copy: is_down(VK_CONTROL) || is_down(VK_MENU),
    }
}

/// Where the pointer is in `window` while the main mouse button is down, whatever window it was
/// pressed in. A finger or a pen is no mouse button. Only Windows is asked: the webviews of Linux
/// and macOS show a press by themselves.
#[cfg(target_os = "windows")]
pub fn pressed_at<R: Runtime>(window: &Window<R>) -> Option<PointerPlace> {
    if !is_down(main_button()) {
        return None;
    }
    let (pointer, corner) = (
        window.cursor_position().ok()?.cast::<i32>(),
        window.inner_position().ok()?,
    );
    Some(PointerPlace {
        x: pointer.x - corner.x,
        y: pointer.y - corner.y,
    })
}

#[cfg(not(target_os = "windows"))]
pub fn pressed_at<R: Runtime>(_window: &Window<R>) -> Option<PointerPlace> {
    None
}

#[cfg(target_os = "windows")]
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;

/// The button that the user clicks with. `GetAsyncKeyState` goes by where the buttons are on the
/// mouse, before the user has them swapped.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn main_button() -> VIRTUAL_KEY {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

    // SAFETY: it takes a number and gives one, from any thread.
    let is_swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    if is_swapped { VK_RBUTTON } else { VK_LBUTTON }
}

/// Whether a key or a mouse button is down now, whichever program has the focus.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn is_down(key: VIRTUAL_KEY) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    // SAFETY: it takes a number and gives one, from any thread. The highest bit, which is the sign,
    // says that the key is down.
    unsafe { GetAsyncKeyState(key.0.into()) < 0 }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use std::time::{Duration, Instant};

    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VK_LCONTROL, VK_LSHIFT,
    };

    use super::*;

    /// Lets go of the key too when the test fails.
    struct PressedKey(VIRTUAL_KEY);

    impl PressedKey {
        fn press(key: VIRTUAL_KEY) -> Self {
            send(key, KEYBD_EVENT_FLAGS::default());
            PressedKey(key)
        }
    }

    impl Drop for PressedKey {
        fn drop(&mut self) {
            send(self.0, KEYEVENTF_KEYUP);
        }
    }

    #[allow(unsafe_code)]
    fn send(key: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: key,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        let size = size_of::<INPUT>().try_into().expect("a small struct");
        // SAFETY: the input is of the type that it says, and `size` is that of one.
        assert_eq!(unsafe { SendInput(&[input], size) }, 1, "no key was sent");
    }

    fn wait_for(expected: HeldKeys) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while held_keys() != expected {
            assert!(Instant::now() < deadline, "still {:?}", held_keys());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Real keys, for the program that has the focus. The mouse is left alone: a press would go to
    /// whatever is under it.
    #[test]
    fn the_system_knows_which_keys_are_held_while_another_program_has_the_focus() {
        let (none, shift) = (
            HeldKeys::default(),
            HeldKeys {
                shift: true,
                copy: false,
            },
        );
        wait_for(none);
        let pressed_shift = PressedKey::press(VK_LSHIFT);
        wait_for(shift);
        let pressed_ctrl = PressedKey::press(VK_LCONTROL);
        wait_for(HeldKeys {
            copy: true,
            ..shift
        });
        drop(pressed_ctrl);
        wait_for(shift);
        drop(pressed_shift);
        wait_for(none);
    }
}
