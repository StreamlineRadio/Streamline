//! The size and place of the main window: what of it is kept, in the `settings` table, and where
//! the window opens again. All of it is in the [`DesktopPixels`] of the system, and each data
//! folder has its own.

use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use streamline_db::{Connection, Writer};

const KEY: &str = "mainWindow.place";

/// Farther than any desktop reaches, and far from where the sums over it overflow.
const MAX_PIXELS: u32 = 1 << 20;
const SCALES: std::ops::RangeInclusive<f64> = 0.25..=16.0;

/// What a system lays its screens out in, and what a place counts. Linux and macOS use logical
/// pixels, in which a window keeps its size on a screen of any scale. Windows uses physical ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopPixels {
    Logical,
    Physical,
}

impl DesktopPixels {
    pub const HERE: DesktopPixels = if cfg!(windows) {
        DesktopPixels::Physical
    } else {
        DesktopPixels::Logical
    };

    /// How many of them a logical pixel takes on a screen of `scale`.
    pub fn per_logical_pixel(self, scale: f64) -> f64 {
        match self {
            DesktopPixels::Logical => 1.0,
            DesktopPixels::Physical => scale,
        }
    }

    /// A place that Tauri gives in physical pixels, of a window or screen of `scale`.
    pub fn point(self, x: i32, y: i32, scale: f64) -> Point {
        let each = self.physical_pixels_each(scale);
        Point {
            x: (f64::from(x) / each).round() as i32,
            y: (f64::from(y) / each).round() as i32,
        }
    }

    /// A size that Tauri gives in physical pixels, of a window or screen of `scale`.
    pub fn size(self, width: u32, height: u32, scale: f64) -> Size {
        let each = self.physical_pixels_each(scale);
        Size {
            width: (f64::from(width) / each).round() as u32,
            height: (f64::from(height) / each).round() as u32,
        }
    }

    /// The bounds of a screen of `scale`, which Tauri gives in physical pixels.
    pub fn rect(self, x: i32, y: i32, width: u32, height: u32, scale: f64) -> Rect {
        let Point { x, y } = self.point(x, y, scale);
        let Size { width, height } = self.size(width, height, scale);
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn physical_pixels_each(self, scale: f64) -> f64 {
        scale / self.per_logical_pixel(scale)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub bounds: Rect,
    /// Without the panels.
    pub work_area: Rect,
    /// [`DesktopPixels`] per logical pixel.
    pub scale: f64,
}

/// What tells whether the screens are still those of last time. Panels don't count.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct KnownScreen {
    pub bounds: Rect,
    pub scale: f64,
}

/// The window while it is neither maximized nor full screen.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalPlace {
    /// The top left of its frame. `None` where an app can't know its place, as on Wayland.
    pub position: Option<Point>,
    /// Of its content, without the frame.
    pub size: Size,
    /// What the title bar and the borders add to it.
    pub frame: Size,
    /// [`DesktopPixels`] per logical pixel on the screen it was on.
    pub scale: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    /// `None` when the window was never seen other than maximized or full screen.
    pub normal: Option<NormalPlace>,
    pub maximized: bool,
    pub fullscreen: bool,
    /// The bounds of the screen it was on, which for a maximized window can be another one than
    /// that of its normal place.
    pub screen: Option<Rect>,
    pub screens: Vec<KnownScreen>,
}

/// What the window reads at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub position: Option<Point>,
    pub size: Size,
    pub frame: Size,
    pub scale: f64,
    pub maximized: bool,
    pub fullscreen: bool,
    pub minimized: bool,
    pub screen: Option<Rect>,
    pub screens: Vec<KnownScreen>,
}

impl WindowPlace {
    /// `None` for a value that isn't one of these, whole and within reason.
    pub fn parse(text: &str) -> Option<WindowPlace> {
        serde_json::from_str(text)
            .ok()
            .filter(WindowPlace::is_within_reason)
    }

    fn is_within_reason(&self) -> bool {
        self.normal.is_none_or(|normal| {
            normal.position.is_none_or(Point::is_within_reason)
                && normal.size.is_within_reason()
                && normal.size.width > 0
                && normal.size.height > 0
                && normal.frame.is_within_reason()
                && SCALES.contains(&normal.scale)
        }) && self.screen.is_none_or(Rect::is_within_reason)
            && self
                .screens
                .iter()
                .all(|screen| screen.bounds.is_within_reason() && SCALES.contains(&screen.scale))
    }

    /// What to keep after the window read `reading`. `None` when it says nothing about where the
    /// window is, as while it is minimized.
    pub fn after(previous: Option<&WindowPlace>, reading: Reading) -> Option<WindowPlace> {
        if reading.minimized || reading.size.width == 0 || reading.size.height == 0 {
            return None;
        }
        let before = previous.and_then(|previous| previous.normal);
        let normal = if reading.maximized || reading.fullscreen {
            before
        } else {
            Some(NormalPlace {
                position: reading
                    .position
                    .or_else(|| before.and_then(|before| before.position)),
                size: reading.size,
                frame: reading.frame,
                scale: reading.scale,
            })
        };
        Some(WindowPlace {
            normal,
            maximized: reading.maximized,
            fullscreen: reading.fullscreen,
            screen: reading.screen,
            screens: reading.screens,
        })
    }

    /// Where the window opens on the screens there are now.
    ///
    /// On the screens of last time it opens exactly where it was, also over two of them or half
    /// off the desktop. When they changed, it opens fully on one of those there are.
    pub fn on(mut self, screens: &[Screen], primary: Option<Screen>) -> WindowPlace {
        let Some(primary) = primary.or_else(|| screens.first().copied()) else {
            return self;
        };
        let Some(mut normal) = self.normal else {
            return self;
        };
        if self.maximized || self.fullscreen {
            normal = normal.taken_along(self.screen, screens);
        }
        let same_screens = self.screens.len() == screens.len()
            && screens.iter().all(|screen| {
                self.screens.contains(&KnownScreen {
                    bounds: screen.bounds,
                    scale: screen.scale,
                })
            });
        let is_in_sight = normal
            .position
            .is_none_or(|position| screen_with_most_of(screens, normal.outer(position)).is_some());
        if !(same_screens && is_in_sight) {
            normal = normal.fitted(screens, primary);
        }
        self.normal = Some(normal);
        self
    }

    /// Whether it opens maximized or full screen with a normal place that no one of `screens`
    /// holds. A window manager puts a new window on one screen before it reads that, and takes
    /// that for the place to go back to. So the window opens minimized, where it isn't seen, and
    /// is moved and maximized before it is restored.
    ///
    /// Not where the window can't be placed, as on Wayland, also with a position that an X11
    /// session kept: there is nothing to move it to.
    pub fn must_open_minimized(&self, screens: &[Screen], can_be_placed: bool) -> bool {
        let Some(normal) = self.normal else {
            return false;
        };
        can_be_placed
            && (self.maximized || self.fullscreen)
            && normal.position.is_some_and(|position| {
                let outer = normal.outer(position);
                !screens
                    .iter()
                    .any(|screen| screen.work_area.contains(outer))
            })
    }
}

impl NormalPlace {
    /// What the window covers on the desktop with its top left at `position`.
    fn outer(&self, position: Point) -> Rect {
        Rect {
            x: position.x,
            y: position.y,
            width: self.size.width.saturating_add(self.frame.width),
            height: self.size.height.saturating_add(self.frame.height),
        }
    }

    /// A maximized window can be moved to another screen, and its normal place goes with it, as it
    /// does for the window manager.
    fn taken_along(mut self, screen: Option<Rect>, screens: &[Screen]) -> NormalPlace {
        let Some(position) = self.position else {
            return self;
        };
        let Some(to) = screens.iter().find(|to| Some(to.bounds) == screen) else {
            return self;
        };
        let from = screen_with_most_of(screens, self.outer(position))
            .map_or(to.bounds, |screen| screen.bounds);
        if from == to.bounds {
            return self;
        }
        self.position = Some(Point {
            x: position.x + to.bounds.x - from.x,
            y: position.y + to.bounds.y - from.y,
        });
        self.fitted(screens, *to)
    }

    /// Fully on one screen: the one that shows most of it, or else `fallback`. It keeps the size
    /// that the user saw, as far as that screen has room for it.
    fn fitted(self, screens: &[Screen], fallback: Screen) -> NormalPlace {
        let target = self
            .position
            .and_then(|position| screen_with_most_of(screens, self.outer(position)))
            .unwrap_or(fallback);
        let factor = target.scale / self.scale;
        let scaled = |size: Size| Size {
            width: (f64::from(size.width) * factor).round() as u32,
            height: (f64::from(size.height) * factor).round() as u32,
        };
        let mut fitted = NormalPlace {
            position: self.position,
            size: scaled(self.size),
            frame: scaled(self.frame),
            scale: target.scale,
        };
        if let Some(position) = fitted.position
            && screens
                .iter()
                .any(|screen| screen.bounds.contains(fitted.outer(position)))
        {
            return fitted;
        }
        let area = target.work_area;
        fitted.size.width = fitted
            .size
            .width
            .min(area.width.saturating_sub(fitted.frame.width))
            .max(1);
        fitted.size.height = fitted
            .size
            .height
            .min(area.height.saturating_sub(fitted.frame.height))
            .max(1);
        fitted.position = fitted.position.map(|position| {
            let outer = fitted.outer(position);
            Point {
                x: position
                    .x
                    .min(
                        area.x
                            .saturating_add_unsigned(area.width.saturating_sub(outer.width)),
                    )
                    .max(area.x),
                y: position
                    .y
                    .min(
                        area.y
                            .saturating_add_unsigned(area.height.saturating_sub(outer.height)),
                    )
                    .max(area.y),
            }
        });
        fitted
    }
}

impl Point {
    fn is_within_reason(self) -> bool {
        self.x.unsigned_abs() <= MAX_PIXELS && self.y.unsigned_abs() <= MAX_PIXELS
    }
}

impl Size {
    fn is_within_reason(self) -> bool {
        self.width <= MAX_PIXELS && self.height <= MAX_PIXELS
    }
}

impl Rect {
    fn is_within_reason(self) -> bool {
        Point {
            x: self.x,
            y: self.y,
        }
        .is_within_reason()
            && Size {
                width: self.width,
                height: self.height,
            }
            .is_within_reason()
    }

    fn right(self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    fn bottom(self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }

    fn contains(self, other: Rect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    fn pixels_shared_with(self, other: Rect) -> i64 {
        let width = self.right().min(other.right()) - i64::from(self.x.max(other.x));
        let height = self.bottom().min(other.bottom()) - i64::from(self.y.max(other.y));
        width.max(0) * height.max(0)
    }
}

/// `None` when no screen shows any of `outer`.
fn screen_with_most_of(screens: &[Screen], outer: Rect) -> Option<Screen> {
    screens
        .iter()
        .map(|screen| (screen.bounds.pixels_shared_with(outer), screen))
        .filter(|(shared, _)| *shared > 0)
        .max_by_key(|(shared, _)| *shared)
        .map(|(_, screen)| *screen)
}

/// Reads the kept place at start, and writes it when it changes.
pub struct PlaceKeeper {
    db_writer: Arc<Writer>,
    kept: Mutex<Option<WindowPlace>>,
}

impl PlaceKeeper {
    pub fn open(db_writer: Arc<Writer>, db_reader: &Connection) -> PlaceKeeper {
        let stored = streamline_db::settings::get(db_reader, KEY).unwrap_or_else(|err| {
            tracing::warn!(%err, "cannot read the window place");
            None
        });
        let kept = stored.and_then(|text| {
            let place = WindowPlace::parse(&text);
            if place.is_none() {
                tracing::warn!("the kept window place is damaged");
            }
            place
        });
        PlaceKeeper {
            db_writer,
            kept: Mutex::new(kept),
        }
    }

    /// Where the window opens now, or `None` for where a new window goes.
    pub fn opening(&self, screens: &[Screen], primary: Option<Screen>) -> Option<WindowPlace> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let opening = kept.take()?.on(screens, primary);
        *kept = Some(opening.clone());
        Some(opening)
    }

    /// Queues the write of what changed, and waits for nothing. `false` when the writer refused
    /// it for now, so that the window has to be read again.
    #[must_use]
    pub fn record(&self, reading: Reading) -> bool {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(place) = WindowPlace::after(kept.as_ref(), reading) else {
            return true;
        };
        if kept.as_ref() == Some(&place) {
            return true;
        }
        let Ok(text) = serde_json::to_string(&place) else {
            return true;
        };
        match self
            .db_writer
            .write(move |conn| streamline_db::settings::set(conn, KEY, &text))
        {
            Ok(_) => *kept = Some(place),
            Err(err) => {
                tracing::warn!(%err, "cannot keep the window place");
                return !matches!(err, streamline_db::Error::WriterFull);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    const fn size(width: u32, height: u32) -> Size {
        Size { width, height }
    }

    /// A screen with a panel of 40 pixels at its bottom.
    fn screen(x: i32, y: i32, width: u32, height: u32) -> Screen {
        Screen {
            bounds: rect(x, y, width, height),
            work_area: rect(x, y, width, height - 40),
            scale: 1.0,
        }
    }

    /// Three screens of 2560 by 1440, side by side.
    fn three_screens() -> Vec<Screen> {
        vec![
            screen(0, 0, 2560, 1440),
            screen(2560, 0, 2560, 1440),
            screen(5120, 0, 2560, 1440),
        ]
    }

    fn known(screens: &[Screen]) -> Vec<KnownScreen> {
        screens
            .iter()
            .map(|screen| KnownScreen {
                bounds: screen.bounds,
                scale: screen.scale,
            })
            .collect()
    }

    /// A window with a title bar of 30 pixels and borders of 2.
    fn normal(x: i32, y: i32, width: u32, height: u32) -> NormalPlace {
        NormalPlace {
            position: Some(Point { x, y }),
            size: size(width, height),
            frame: size(4, 32),
            scale: 1.0,
        }
    }

    fn place(normal: NormalPlace, screen: &Screen, screens: &[Screen]) -> WindowPlace {
        WindowPlace {
            normal: Some(normal),
            maximized: false,
            fullscreen: false,
            screen: Some(screen.bounds),
            screens: known(screens),
        }
    }

    fn opened(place: WindowPlace, screens: &[Screen]) -> NormalPlace {
        place
            .on(screens, screens.first().copied())
            .normal
            .expect("the place has a normal one")
    }

    fn reading(position: Point, size: Size) -> Reading {
        Reading {
            position: Some(position),
            size,
            frame: self::size(4, 32),
            scale: 1.0,
            maximized: false,
            fullscreen: false,
            minimized: false,
            screen: Some(rect(0, 0, 2560, 1440)),
            screens: known(&three_screens()),
        }
    }

    #[test]
    fn a_place_is_read_back_as_it_was_written() {
        let screens = three_screens();
        let place = place(normal(2700, 100, 900, 600), &screens[1], &screens);

        let text = serde_json::to_string(&place).unwrap();

        assert_eq!(WindowPlace::parse(&text), Some(place));
    }

    #[test]
    fn a_damaged_value_is_no_place() {
        let screens = three_screens();
        let whole =
            serde_json::to_value(place(normal(10, 10, 900, 600), &screens[0], &screens)).unwrap();
        let broken = |pointer: &str, value: serde_json::Value| {
            let mut broken = whole.clone();
            *broken.pointer_mut(pointer).expect(pointer) = value;
            broken.to_string()
        };
        let damaged = [
            String::new(),
            "not json".to_owned(),
            "null".to_owned(),
            "[]".to_owned(),
            "{}".to_owned(),
            whole.to_string()[..40].to_owned(),
            broken("/normal/size/width", 0.into()),
            broken("/normal/size/height", 0.into()),
            broken("/normal/size/width", 4_000_000_000_u32.into()),
            broken("/normal/size/width", (-5).into()),
            broken("/normal/frame/height", 4_000_000_000_u32.into()),
            broken("/normal/position/x", i32::MAX.into()),
            broken("/normal/position/y", i32::MIN.into()),
            broken("/normal/scale", 0.into()),
            broken("/normal/scale", (-1).into()),
            broken("/normal/scale", "2".into()),
            broken("/screen/width", 4_000_000_000_u32.into()),
            broken("/screens/0/bounds/x", i32::MIN.into()),
            broken("/screens/0/scale", 1000.into()),
        ];

        for value in damaged {
            assert_eq!(WindowPlace::parse(&value), None, "{value}");
        }
    }

    #[test]
    fn on_the_same_screens_the_window_opens_exactly_where_it_was() {
        let screens = three_screens();
        for (name, was) in [
            ("on the third screen", normal(5300, 200, 900, 600)),
            ("over two screens", normal(2000, 100, 1200, 800)),
            ("half off the desktop", normal(-400, 100, 900, 600)),
            ("under the panel", normal(100, 1000, 900, 600)),
        ] {
            let kept = place(was, &screens[0], &screens);

            assert_eq!(kept.clone().on(&screens, None), kept, "{name}");
        }
    }

    #[test]
    fn a_window_that_is_nowhere_on_the_same_screens_comes_back_onto_one() {
        let screens = three_screens();
        let kept = place(normal(100, 9000, 900, 600), &screens[0], &screens);

        assert_eq!(opened(kept, &screens), normal(100, 1400 - 632, 900, 600));
    }

    #[test]
    fn a_screen_that_is_listed_later_is_still_the_same_screen() {
        let screens = three_screens();
        let kept = place(normal(-400, 100, 900, 600), &screens[0], &screens);
        let reordered = [screens[2], screens[0], screens[1]];

        assert_eq!(opened(kept, &reordered), normal(-400, 100, 900, 600));
    }

    #[test]
    fn a_moved_panel_changes_nothing() {
        let screens = three_screens();
        let kept = place(normal(-400, 100, 900, 600), &screens[0], &screens);
        let mut with_another_panel = screens.clone();
        with_another_panel[0].work_area = rect(0, 60, 2560, 1380);

        assert_eq!(
            opened(kept, &with_another_panel),
            normal(-400, 100, 900, 600)
        );
    }

    #[test]
    fn when_its_screen_is_gone_the_window_opens_fully_on_the_primary_one() {
        let screens = three_screens();
        let kept = place(normal(5300, 200, 900, 600), &screens[2], &screens);
        let left = [screens[0], screens[1]];

        let opening = kept.on(&left, Some(left[1]));

        // At the right edge of the primary screen, the nearest it gets to where it was.
        assert_eq!(opening.normal, Some(normal(5120 - 904, 200, 900, 600)));
    }

    #[test]
    fn without_a_primary_screen_the_first_one_takes_the_window() {
        let screens = three_screens();
        let kept = place(normal(5300, 200, 900, 600), &screens[2], &screens);

        let opening = kept.on(&screens[..2], None);

        assert_eq!(opening.normal, Some(normal(2560 - 904, 200, 900, 600)));
    }

    #[test]
    fn a_smaller_screen_shrinks_the_window_into_its_work_area() {
        let screens = three_screens();
        let kept = place(normal(100, 100, 2000, 1300), &screens[0], &screens);
        let laptop = [screen(0, 0, 1366, 768)];

        assert_eq!(opened(kept, &laptop), normal(0, 0, 1366 - 4, 768 - 40 - 32));
    }

    #[test]
    fn a_window_that_is_half_off_the_changed_screens_moves_onto_the_one_with_most_of_it() {
        let screens = three_screens();
        let kept = place(normal(4700, 1100, 900, 600), &screens[1], &screens);
        let left = [screens[0], screens[1]];

        assert_eq!(
            opened(kept, &left),
            normal(5120 - 904, 1440 - 40 - 632, 900, 600)
        );
    }

    #[test]
    fn a_window_that_is_left_of_or_above_a_screen_moves_right_and_down() {
        let screens = three_screens();
        let kept = place(normal(-500, -300, 900, 600), &screens[0], &screens);

        assert_eq!(opened(kept, &screens[..1]), normal(0, 0, 900, 600));
    }

    #[test]
    fn a_window_that_is_fully_on_one_of_the_changed_screens_stays() {
        let screens = three_screens();
        let kept = place(normal(2700, 100, 900, 600), &screens[1], &screens);

        assert_eq!(opened(kept, &screens[..2]), normal(2700, 100, 900, 600));
    }

    #[test]
    fn on_a_screen_with_another_scale_the_window_keeps_the_size_the_user_saw() {
        let screens = three_screens();
        let kept = place(normal(100, 100, 900, 600), &screens[0], &screens);
        let mut sharp = screen(0, 0, 3840, 2160);
        sharp.scale = 2.0;

        assert_eq!(
            opened(kept, &[sharp]),
            NormalPlace {
                position: Some(Point { x: 100, y: 100 }),
                size: size(1800, 1200),
                frame: size(8, 64),
                scale: 2.0,
            }
        );
    }

    #[test]
    fn a_window_without_a_position_only_has_its_size_fitted() {
        let screens = three_screens();
        let mut was = normal(0, 0, 2000, 1300);
        was.position = None;
        let kept = place(was, &screens[0], &screens);

        let opening = opened(kept, &[screen(0, 0, 1366, 768)]);

        assert_eq!(opening.position, None);
        assert_eq!(opening.size, size(1362, 696));
    }

    #[test]
    fn a_maximized_window_that_went_to_another_screen_takes_its_normal_place_along() {
        let screens = three_screens();
        let mut kept = place(normal(100, 200, 900, 600), &screens[2], &screens);
        kept.maximized = true;

        let opening = kept.on(&screens, Some(screens[0]));

        assert_eq!(opening.normal, Some(normal(5220, 200, 900, 600)));
        assert!(opening.maximized);
    }

    #[test]
    fn a_full_screen_window_whose_screen_is_gone_stays_full_screen_on_another() {
        let screens = three_screens();
        let mut kept = place(normal(5300, 200, 900, 600), &screens[2], &screens);
        kept.fullscreen = true;

        let opening = kept.on(&screens[..1], None);

        assert!(opening.fullscreen);
        assert_eq!(opening.normal, Some(normal(2560 - 904, 200, 900, 600)));
    }

    #[test]
    fn without_any_screen_the_place_is_left_as_it_is() {
        let screens = three_screens();
        let kept = place(normal(5300, 200, 900, 600), &screens[2], &screens);

        assert_eq!(kept.clone().on(&[], None), kept);
    }

    #[test]
    fn a_reading_of_a_normal_window_is_its_place() {
        let kept = WindowPlace::after(None, reading(Point { x: 40, y: 50 }, size(900, 600)));

        assert_eq!(
            kept,
            Some(WindowPlace {
                normal: Some(normal(40, 50, 900, 600)),
                maximized: false,
                fullscreen: false,
                screen: Some(rect(0, 0, 2560, 1440)),
                screens: known(&three_screens()),
            })
        );
    }

    #[test]
    fn a_maximized_or_full_screen_window_keeps_its_normal_place() {
        let screens = three_screens();
        let was = place(normal(40, 50, 900, 600), &screens[0], &screens);
        for (maximized, fullscreen) in [(true, false), (false, true), (true, true)] {
            let mut big = reading(Point { x: 0, y: 0 }, size(2556, 1368));
            big.maximized = maximized;
            big.fullscreen = fullscreen;
            big.screen = Some(screens[1].bounds);

            let kept = WindowPlace::after(Some(&was), big).unwrap();

            assert_eq!(kept.normal, was.normal);
            assert_eq!((kept.maximized, kept.fullscreen), (maximized, fullscreen));
            assert_eq!(kept.screen, Some(screens[1].bounds));
        }
    }

    #[test]
    fn a_window_that_was_only_ever_maximized_has_no_normal_place() {
        let mut big = reading(Point { x: 0, y: 0 }, size(2556, 1368));
        big.maximized = true;

        let kept = WindowPlace::after(None, big).unwrap();

        assert_eq!(kept.normal, None);
        assert!(kept.maximized);
    }

    #[test]
    fn a_minimized_window_or_one_without_a_size_says_nothing() {
        let mut minimized = reading(Point { x: 0, y: 0 }, size(900, 600));
        minimized.minimized = true;

        assert_eq!(WindowPlace::after(None, minimized), None);
        for empty in [size(0, 600), size(900, 0)] {
            assert_eq!(
                WindowPlace::after(None, reading(Point { x: 0, y: 0 }, empty)),
                None
            );
        }
    }

    #[test]
    fn a_reading_without_a_position_keeps_the_one_from_before() {
        let screens = three_screens();
        let was = place(normal(40, 50, 900, 600), &screens[0], &screens);
        let mut without = reading(Point { x: 0, y: 0 }, size(1000, 700));
        without.position = None;

        let kept = WindowPlace::after(Some(&was), without).unwrap();

        assert_eq!(kept.normal, Some(normal(40, 50, 1000, 700)));
    }

    fn keeper(dir: &TempDir) -> (PlaceKeeper, Arc<Writer>) {
        let path = dir.path().join("streamline.db");
        let db_writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
        let db_reader = streamline_db::open(&path).unwrap();
        (
            PlaceKeeper::open(Arc::clone(&db_writer), &db_reader),
            db_writer,
        )
    }

    fn committed(db_writer: &Writer) {
        db_writer
            .write(|_| Ok(()))
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();
    }

    #[test]
    fn a_new_data_folder_has_no_place() {
        let dir = tempfile::tempdir().unwrap();

        let (keeper, _db_writer) = keeper(&dir);

        assert_eq!(keeper.opening(&three_screens(), None), None);
    }

    #[test]
    fn what_was_recorded_is_where_the_window_opens_the_next_time() {
        let dir = tempfile::tempdir().unwrap();
        let (first, db_writer) = keeper(&dir);
        assert!(first.record(reading(Point { x: 40, y: 50 }, size(900, 600))));
        assert!(first.record(reading(Point { x: 2700, y: 90 }, size(1000, 700))));
        committed(&db_writer);

        let (second, _db_writer) = keeper(&dir);
        let opening = second.opening(&three_screens(), None).unwrap();

        assert_eq!(opening.normal, Some(normal(2700, 90, 1000, 700)));
    }

    #[test]
    fn a_reading_that_changes_nothing_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let (keeper, db_writer) = keeper(&dir);
        assert!(keeper.record(reading(Point { x: 40, y: 50 }, size(900, 600))));
        db_writer
            .write(|conn| streamline_db::settings::set(conn, KEY, "overwritten"))
            .unwrap();

        assert!(keeper.record(reading(Point { x: 40, y: 50 }, size(900, 600))));
        committed(&db_writer);

        let stored = streamline_db::settings::get_from_file(&dir.path().join("streamline.db"), KEY);
        assert_eq!(stored.unwrap().as_deref(), Some("overwritten"));
    }

    #[test]
    fn a_damaged_stored_value_gives_no_place() {
        let dir = tempfile::tempdir().unwrap();
        let (_keeper, db_writer) = keeper(&dir);
        db_writer
            .write(|conn| streamline_db::settings::set(conn, KEY, "{broken"))
            .unwrap();
        committed(&db_writer);

        let (next, _db_writer) = keeper(&dir);

        assert_eq!(next.opening(&three_screens(), None), None);
    }

    #[test]
    fn logical_pixels_give_a_window_the_same_numbers_on_a_screen_of_any_scale() {
        let pixels = DesktopPixels::Logical;

        // A window of 800 by 500, which Tauri gives as 1600 by 1000 on a screen of scale 2.
        assert_eq!(pixels.size(1600, 1000, 2.0), size(800, 500));
        assert_eq!(pixels.size(800, 500, 1.0), size(800, 500));
        assert_eq!(pixels.point(400, 200, 2.0), Point { x: 200, y: 100 });
        assert_eq!(pixels.per_logical_pixel(2.0), 1.0);
    }

    /// In physical pixels a Retina screen of 1512 logical pixels wide would cover the screen right
    /// of it, and a window there would open on the Retina screen.
    #[test]
    fn screens_of_mixed_scales_lie_side_by_side_in_logical_pixels() {
        let pixels = DesktopPixels::Logical;

        let retina = pixels.rect(0, 0, 3024, 1964, 2.0);
        let external = pixels.rect(1512, 0, 1920, 1080, 1.0);

        assert_eq!(retina, rect(0, 0, 1512, 982));
        assert_eq!(external, rect(1512, 0, 1920, 1080));
        assert_eq!(pixels.point(2000, 100, 1.0), Point { x: 2000, y: 100 });
    }

    #[test]
    fn windows_lays_its_screens_out_in_physical_pixels() {
        let pixels = DesktopPixels::Physical;

        assert_eq!(pixels.size(1200, 750, 1.5), size(1200, 750));
        assert_eq!(pixels.point(2700, 100, 1.5), Point { x: 2700, y: 100 });
        assert_eq!(
            pixels.rect(2560, 0, 3840, 2160, 1.5),
            rect(2560, 0, 3840, 2160)
        );
        assert_eq!(pixels.per_logical_pixel(1.5), 1.5);
    }

    #[test]
    fn a_write_that_a_full_queue_refuses_is_made_by_reading_again() {
        let dir = tempfile::tempdir().unwrap();
        let (keeper, db_writer) = keeper(&dir);
        let (has_stalled, stalled) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        db_writer
            .write(move |_| {
                has_stalled.send(()).unwrap();
                let _ = released.recv();
                Ok(())
            })
            .unwrap();
        stalled.recv().unwrap();
        let mut last_queued = None;
        while let Ok(done) = db_writer.write(|_| Ok(())) {
            last_queued = Some(done);
        }

        let moved = reading(Point { x: 40, y: 50 }, size(900, 600));
        assert!(!keeper.record(moved.clone()));

        drop(release);
        // Once the last of them is answered, the writer has taken them all off its queue.
        last_queued.unwrap().blocking_recv().unwrap().unwrap();
        assert!(keeper.record(moved));
        committed(&db_writer);
        let stored = streamline_db::settings::get_from_file(&dir.path().join("streamline.db"), KEY);
        assert!(stored.unwrap().is_some());
    }

    #[test]
    fn a_maximized_window_with_a_place_that_no_screen_holds_must_open_minimized() {
        let screens = three_screens();
        for (name, was) in [
            ("over two screens", normal(4600, 100, 1200, 800)),
            ("under the panel", normal(100, 1000, 900, 600)),
        ] {
            for (maximized, fullscreen) in [(true, false), (false, true), (true, true)] {
                let place = WindowPlace {
                    maximized,
                    fullscreen,
                    ..place(was, &screens[2], &screens)
                };

                assert!(place.must_open_minimized(&screens, true), "{name}");
            }
        }
    }

    #[test]
    fn every_other_window_opens_as_it_is() {
        let screens = three_screens();
        let over_two = place(normal(4600, 100, 1200, 800), &screens[2], &screens);
        let maximized = |normal: Option<NormalPlace>| WindowPlace {
            normal,
            maximized: true,
            ..over_two.clone()
        };

        for (name, place) in [
            ("not maximized", over_two.clone()),
            (
                "maximized from one screen",
                maximized(Some(normal(2700, 100, 900, 600))),
            ),
            (
                "maximized without a position",
                maximized(Some(NormalPlace {
                    position: None,
                    ..normal(0, 0, 900, 600)
                })),
            ),
            ("never seen but maximized", maximized(None)),
        ] {
            assert!(!place.must_open_minimized(&screens, true), "{name}");
        }
    }

    /// A place kept on X11 has a position, which a Wayland session of the same screens reads too.
    #[test]
    fn no_window_opens_minimized_where_it_cannot_be_placed() {
        let screens = three_screens();
        let place = WindowPlace {
            maximized: true,
            ..place(normal(4600, 100, 1200, 800), &screens[2], &screens)
        };

        assert!(!place.must_open_minimized(&screens, false));
    }
}
