//! The main window's side of `streamline_core::window_place`: the window is put at its place
//! before it shows, and read again while it moves and when it closes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use streamline_core::window_place::{
    DesktopPixels, KnownScreen, PlaceKeeper, Reading, Rect, Screen, Size, WindowPlace,
};
use tauri::{AppHandle, Manager, Monitor, Runtime, WebviewWindow};
#[cfg(not(any(windows, target_os = "linux")))]
use tauri::{LogicalPosition as DesktopPosition, LogicalSize as DesktopSize};
#[cfg(windows)]
use tauri::{PhysicalPosition as DesktopPosition, PhysicalSize as DesktopSize};

use crate::lifecycle::MAIN_WINDOW;

/// A window that moves or changes size is read this long after the first change, and no more often
/// while it goes on.
const READ_AFTER: Duration = Duration::from_secs(1);

pub(crate) struct MainWindowPlace {
    keeper: PlaceKeeper,
    /// Before its first change the window may not be on screen, and reads nothing of use.
    has_changed: AtomicBool,
    read_is_due: AtomicBool,
}

impl MainWindowPlace {
    pub(crate) fn new(keeper: PlaceKeeper) -> Self {
        Self {
            keeper,
            has_changed: AtomicBool::new(false),
            read_is_due: AtomicBool::new(false),
        }
    }
}

/// Where the main window opens, or `None` for where a new window goes.
pub(crate) fn opening<R: Runtime>(app: &AppHandle<R>) -> Option<WindowPlace> {
    let main_window_place = app.try_state::<MainWindowPlace>()?;
    let screens = app
        .available_monitors()
        .inspect_err(|err| tracing::warn!(%err, "cannot list the screens"))
        .unwrap_or_default();
    let primary = app.primary_monitor().ok().flatten();
    main_window_place.keeper.opening(
        &screens.iter().map(screen_of).collect::<Vec<_>>(),
        primary.as_ref().map(screen_of),
    )
}

/// Puts a window that doesn't show yet at `place`.
#[cfg(target_os = "linux")]
pub(crate) fn apply<R: Runtime>(
    window: &WebviewWindow<R>,
    place: &WindowPlace,
) -> tauri::Result<()> {
    use gtk::prelude::GtkWindowExt;

    // Straight to GTK: Tauri queues these, and maximizes only after the window shows.
    let gtk_window = window.gtk_window()?;
    let screens: Vec<Screen> = window.available_monitors()?.iter().map(screen_of).collect();
    let opens_minimized = place.must_open_minimized(&screens, knows_its_position(window)?);
    let (maximized, fullscreen) = (place.maximized, place.fullscreen);
    let set_state = move |gtk_window: &gtk::ApplicationWindow| {
        if maximized {
            gtk_window.maximize();
        }
        if fullscreen {
            gtk_window.fullscreen();
        }
    };
    // GTK counts in logical pixels, as the kept place does on Linux.
    if let Some(normal) = place.normal {
        if let Some(position) = normal.position {
            let (x, y) = (position.x, position.y);
            gtk_window.move_(x, y);
            if opens_minimized {
                gtk_window.iconify();
                move_then_restore(&gtk_window, x, y, set_state);
            } else if !maximized && !fullscreen {
                move_again_once_shown(&gtk_window, x, y);
            }
        }
        gtk_window.resize(normal.size.width as i32, normal.size.height as i32);
    }
    if !opens_minimized {
        set_state(&gtk_window);
    }
    Ok(())
}

/// Moves the minimized window as soon as the window manager has it, gives it its state, and
/// restores it. All in one go, so that the window manager never shows it elsewhere.
#[cfg(target_os = "linux")]
fn move_then_restore(
    gtk_window: &gtk::ApplicationWindow,
    x: i32,
    y: i32,
    set_state: impl Fn(&gtk::ApplicationWindow) + 'static,
) {
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    let is_done = std::cell::Cell::new(false);
    gtk_window.connect_map(move |gtk_window| {
        if is_done.replace(true) {
            return;
        }
        // GDK's move is sent at once, and GTK's own would follow the state, which refuses it.
        if let Some(gdk_window) = gtk_window.window() {
            gdk_window.move_(x, y);
        }
        set_state(gtk_window);
        gtk_window.deiconify();
        // A window that was minimized is restored without focus. Not so one that opens behind the
        // active window.
        if gtk_window.gets_focus_on_map() {
            gtk_window.present();
        }
    });
}

/// A window manager puts a new window fully on one screen, also one that was over two of them or
/// partly off the desktop. It does take a move of a window that shows.
#[cfg(target_os = "linux")]
fn move_again_once_shown(gtk_window: &gtk::ApplicationWindow, x: i32, y: i32) {
    use gtk::prelude::{GtkWindowExt, WidgetExtManual};

    let has_moved = std::cell::Cell::new(false);
    gtk_window.connect_map_event(move |gtk_window, _| {
        if !has_moved.replace(true) {
            gtk_window.move_(x, y);
        }
        gtk::glib::Propagation::Proceed
    });
}

/// Puts a window that doesn't show yet at `place`.
#[cfg(not(target_os = "linux"))]
pub(crate) fn apply<R: Runtime>(
    window: &WebviewWindow<R>,
    place: &WindowPlace,
) -> tauri::Result<()> {
    if let Some(normal) = place.normal {
        // The position first: on Windows, a screen with another scale resizes the window that
        // moves to it.
        if let Some(position) = normal.position {
            window.set_position(DesktopPosition::new(position.x, position.y))?;
        }
        window.set_size(DesktopSize::new(normal.size.width, normal.size.height))?;
    }
    if place.maximized {
        window.maximize()?;
    }
    if place.fullscreen {
        window.set_fullscreen(true)?;
    }
    Ok(())
}

/// The main window moved or changed its size. It is read in a while, on the main thread, which
/// then only queues the write.
pub(crate) fn changed<R: Runtime>(app: &AppHandle<R>) {
    let Some(main_window_place) = app.try_state::<MainWindowPlace>() else {
        return;
    };
    main_window_place.has_changed.store(true, Ordering::Release);
    if main_window_place.read_is_due.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(READ_AFTER).await;
        let app_handle = app.clone();
        // Fails when the app is gone, which has read the window on its way out.
        let _ = app.run_on_main_thread(move || {
            if let Some(main_window_place) = app_handle.try_state::<MainWindowPlace>() {
                main_window_place
                    .read_is_due
                    .store(false, Ordering::Release);
            }
            read(&app_handle);
        });
    });
}

/// Reads the main window now and keeps what changed. Only for the main thread, where reading a
/// window waits for nothing.
pub(crate) fn read<R: Runtime>(app: &AppHandle<R>) {
    let Some(main_window_place) = app.try_state::<MainWindowPlace>() else {
        return;
    };
    if !main_window_place.has_changed.load(Ordering::Acquire) {
        return;
    }
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    match reading_of(&window) {
        // Refused for now: it is read once more in a while.
        Ok(Some(reading)) => {
            if !main_window_place.keeper.record(reading) {
                changed(app);
            }
        }
        Ok(None) => {}
        Err(err) => tracing::warn!(%err, "cannot read where the window is"),
    }
}

/// `None` while the window is not on screen, as when the app shuts down.
fn reading_of<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<Option<Reading>> {
    if !window.is_visible()? {
        return Ok(None);
    }
    let pixels = DesktopPixels::HERE;
    let scale = window.scale_factor()?;
    let size = content_size(window)?;
    let outer = window.outer_size()?;
    let outer = pixels.size(outer.width, outer.height, scale);
    let position = if knows_its_position(window)? {
        let position = window.outer_position()?;
        Some(pixels.point(position.x, position.y, scale))
    } else {
        None
    };
    Ok(Some(Reading {
        position,
        size,
        frame: Size {
            width: outer.width.saturating_sub(size.width),
            height: outer.height.saturating_sub(size.height),
        },
        scale: pixels.per_logical_pixel(scale),
        maximized: window.is_maximized()?,
        fullscreen: is_full_screen(window)?,
        minimized: window.is_minimized()?,
        screen: window.current_monitor()?.as_ref().map(bounds_of),
        screens: window
            .available_monitors()?
            .iter()
            .map(|monitor| KnownScreen {
                bounds: bounds_of(monitor),
                scale: pixels.per_logical_pixel(monitor.scale_factor()),
            })
            .collect(),
    }))
}

/// GTK's own size, which is what it takes back. Tauri's `inner_size` also has the title bar and
/// the shadow that GTK draws itself where the system draws none, as GNOME on Wayland.
#[cfg(target_os = "linux")]
fn content_size<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<Size> {
    use gtk::prelude::GtkWindowExt;

    let (width, height) = window.gtk_window()?.size();
    Ok(Size {
        width: width.max(0) as u32,
        height: height.max(0) as u32,
    })
}

#[cfg(not(target_os = "linux"))]
fn content_size<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<Size> {
    let inner = window.inner_size()?;
    Ok(DesktopPixels::HERE.size(inner.width, inner.height, window.scale_factor()?))
}

/// Wayland tells an app nothing about where its window is.
#[cfg(target_os = "linux")]
fn knows_its_position<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<bool> {
    use gtk::gdk::prelude::DisplayExtManual;
    use gtk::prelude::WidgetExt;

    Ok(!window.gtk_window()?.display().backend().is_wayland())
}

#[cfg(not(target_os = "linux"))]
fn knows_its_position<R: Runtime>(_window: &WebviewWindow<R>) -> tauri::Result<bool> {
    Ok(true)
}

/// Tauri's `is_fullscreen` only knows of the full screen the app asked for, not of one that the
/// window manager gave.
#[cfg(target_os = "linux")]
fn is_full_screen<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<bool> {
    use gtk::prelude::WidgetExt;

    Ok(window.gtk_window()?.window().is_some_and(|gdk_window| {
        gdk_window
            .state()
            .contains(gtk::gdk::WindowState::FULLSCREEN)
    }))
}

#[cfg(not(target_os = "linux"))]
fn is_full_screen<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<bool> {
    window.is_fullscreen()
}

fn screen_of(monitor: &Monitor) -> Screen {
    let work_area = monitor.work_area();
    let scale = monitor.scale_factor();
    Screen {
        bounds: bounds_of(monitor),
        work_area: DesktopPixels::HERE.rect(
            work_area.position.x,
            work_area.position.y,
            work_area.size.width,
            work_area.size.height,
            scale,
        ),
        scale: DesktopPixels::HERE.per_logical_pixel(scale),
    }
}

fn bounds_of(monitor: &Monitor) -> Rect {
    DesktopPixels::HERE.rect(
        monitor.position().x,
        monitor.position().y,
        monitor.size().width,
        monitor.size().height,
        monitor.scale_factor(),
    )
}
