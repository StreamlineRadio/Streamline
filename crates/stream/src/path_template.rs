//! Where the files of a recording go. The user gives a template, like
//! `~/Music/recording-{date}-{time}.{format}`, which every file fills in when it starts.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::{env, fs};

use jiff::ZonedDateTime;
use jiff::civil::DateTime;

/// The tokens that every file fills in: the date and the time it starts, on the clock of the
/// computer, and the extension of its format.
const DATE: &str = "{date}";
const TIME: &str = "{time}";
const FORMAT: &str = "{format}";
const DEFAULT_FILENAME: &str = "recording";
/// File systems take 255 bytes or more. The extension and the number of a file go on top of this.
const MAX_NAME_BYTES: usize = 230;

/// A template in the two parts that the user edits. `filename` has no extension.
#[derive(Debug, PartialEq, Eq)]
pub struct ParsedPathTemplate {
    pub folder: String,
    pub filename: String,
}

/// Ported as-is from `path-template.ts` of the Electron app, `electron-final` tag, like
/// [`compose_path_template`].
pub fn parse_path_template(template: &str) -> ParsedPathTemplate {
    let (folder, tail) = template.rsplit_once('/').unwrap_or(("", template));
    ParsedPathTemplate {
        folder: folder.to_owned(),
        filename: without_extension(tail).to_owned(),
    }
}

/// Only takes off a literal extension when there is no `{format}` token. Otherwise a name with dots
/// ("recording.with.dots") gets truncated.
fn without_extension(tail: &str) -> &str {
    let token = tail.len().saturating_sub(".{format}".len());
    if let Some((name, extension)) = tail.split_at_checked(token)
        && extension.eq_ignore_ascii_case(".{format}")
    {
        return name;
    }
    match tail.rsplit_once('.') {
        Some((name, extension)) if !extension.is_empty() && !extension.contains(['{', '}']) => name,
        _ => tail,
    }
}

pub fn compose_path_template(folder: &str, filename: &str) -> String {
    let filename = match filename.trim() {
        "" => DEFAULT_FILENAME,
        filename => filename,
    };
    let folder = folder.strip_suffix('/').unwrap_or(folder);
    let separator = if folder.is_empty() { "" } else { "/" };
    format!("{folder}{separator}{filename}.{FORMAT}")
}

/// The path that a file started now would get, with the number after its name when it needs one.
/// Nothing is made for it. `None` when the template doesn't say from the root on where the folder
/// is, and a recording would fail.
pub fn path_of_new_file(template: &str, extension: &'static str) -> Option<PathBuf> {
    let now = ZonedDateTime::now().datetime();
    let (path, _) = FilePath::new(template, extension, now)?.first_free(|path| {
        match fs::symlink_metadata(path) {
            Ok(_) => Err(ErrorKind::AlreadyExists.into()),
            Err(_) => Ok(()),
        }
    });
    Some(path)
}

/// Where one file goes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FilePath {
    /// The folder that has to be there.
    pub(crate) folder: PathBuf,
    /// The folders in it with a token in their name, and the ones in those. They are made.
    pub(crate) subfolders: Vec<String>,
    /// Without its extension.
    pub(crate) name: String,
    pub(crate) extension: &'static str,
}

impl FilePath {
    /// Fills in the template for a file that starts at `started`. A leading `~` is the home folder.
    /// `None` when the template doesn't say from the root on where the folder is.
    ///
    /// What is filled in or made here gets a name that Windows takes too, so a recording can go to
    /// a drive that is used there. A folder that is there already keeps its name.
    pub(crate) fn new(template: &str, extension: &'static str, started: DateTime) -> Option<Self> {
        let template = if cfg!(windows) {
            template.replace('\\', "/")
        } else {
            template.to_owned()
        };
        let fill_in = |text: &str| {
            let text = text
                .replace(DATE, &started.strftime("%Y-%m-%d").to_string())
                .replace(TIME, &started.strftime("%H-%M-%S").to_string())
                .replace(FORMAT, extension);
            file_name(&text)
        };
        let parsed = parse_path_template(&template);
        // The slash stays with the folder: `E:` alone isn't the root of the drive.
        let folders = &template[..template.rfind('/')? + 1];
        let first_token = [DATE, TIME, FORMAT]
            .iter()
            .filter_map(|token| folders.find(token))
            .min();
        let (folder, subfolders) = match first_token {
            Some(token) => folders.split_at(folders[..token].rfind('/').map_or(0, |at| at + 1)),
            None => (folders, ""),
        };
        // On Windows this turns every `/` into the `\` that a path has there.
        let folder: PathBuf = in_home(folder)?.components().collect();
        if !folder.is_absolute() {
            return None;
        }
        Some(Self {
            folder,
            subfolders: subfolders
                .split('/')
                .filter(|name| !name.is_empty())
                .map(fill_in)
                .collect(),
            name: fill_in(&parsed.filename),
            extension,
        })
    }

    pub(crate) fn full_folder(&self) -> PathBuf {
        let mut folder = self.folder.clone();
        folder.extend(&self.subfolders);
        folder
    }

    /// Has `make` try the names in turn, until it doesn't say [`ErrorKind::AlreadyExists`]. Gives
    /// the path that it tried last, and what it said there.
    pub(crate) fn first_free<T>(
        &self,
        mut make: impl FnMut(&Path) -> io::Result<T>,
    ) -> (PathBuf, io::Result<T>) {
        let mut number = 1;
        loop {
            let path = self.numbered(number);
            match make(&path) {
                Err(err) if err.kind() == ErrorKind::AlreadyExists => number += 1,
                made => return (path, made),
            }
        }
    }

    /// The path of the first file with this name (`number` 1), or of a later one: `show.mp3`,
    /// `show (2).mp3`, `show (3).mp3`.
    pub(crate) fn numbered(&self, number: u32) -> PathBuf {
        let Self {
            name, extension, ..
        } = self;
        self.full_folder().join(match number {
            1 => format!("{name}.{extension}"),
            _ => format!("{name} ({number}).{extension}"),
        })
    }
}

fn in_home(folder: &str) -> Option<PathBuf> {
    match folder.strip_prefix("~/") {
        Some(rest) => Some(env::home_dir()?.join(rest)),
        None => Some(Path::new(folder).to_owned()),
    }
}

/// `text` as the name of a file or a folder that every system takes: one name and never a path,
/// without the characters and the names that Windows refuses, and not too long.
fn file_name(text: &str) -> String {
    let mut name: String = text
        .chars()
        .map(|character| match character {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            character if character.is_control() => '_',
            character => character,
        })
        .collect();
    name.truncate(name.floor_char_boundary(MAX_NAME_BYTES));
    let name = name.trim_start().trim_end_matches([' ', '.']);
    if name.is_empty() {
        DEFAULT_FILENAME.to_owned()
    } else if is_device(name) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

/// Windows opens a device for these names, whatever their case and extension.
fn is_device(name: &str) -> bool {
    let name = name.split('.').next().unwrap_or(name).trim_end();
    let name = name.to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&name.as_str()) {
        return true;
    }
    ["COM", "LPT"].iter().any(|port| {
        name.strip_prefix(port).is_some_and(|number| {
            let mut characters = number.chars();
            matches!(characters.next(), Some('0'..='9' | '¹' | '²' | '³'))
                && characters.next().is_none()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(folder: &str, filename: &str) -> ParsedPathTemplate {
        ParsedPathTemplate {
            folder: folder.to_owned(),
            filename: filename.to_owned(),
        }
    }

    // The cases of `path-template.spec.ts`, by the same names.

    #[test]
    fn splits_folder_and_filename_stripping_the_format_token() {
        assert_eq!(
            parse_path_template("~/Music/Recordings/show.{format}"),
            parsed("~/Music/Recordings", "show")
        );
    }

    #[test]
    fn preserves_dots_inside_the_filename_when_format_is_present() {
        assert_eq!(
            parse_path_template("~/Music/recording.with.dots.{format}"),
            parsed("~/Music", "recording.with.dots")
        );
    }

    #[test]
    fn keeps_date_and_time_tokens_in_the_filename() {
        assert_eq!(
            parse_path_template("~/recordings/{date}-{time}.{format}"),
            parsed("~/recordings", "{date}-{time}")
        );
    }

    #[test]
    fn falls_back_to_literal_extension_strip_when_no_format_token_is_present() {
        assert_eq!(
            parse_path_template("~/Music/show.mp3"),
            parsed("~/Music", "show")
        );
    }

    #[test]
    fn does_not_strip_dots_from_inside_a_filename_in_legacy_mode() {
        assert_eq!(
            parse_path_template("~/Music/show.draft.mp3"),
            parsed("~/Music", "show.draft")
        );
    }

    #[test]
    fn handles_missing_folder() {
        assert_eq!(parse_path_template("show.{format}"), parsed("", "show"));
    }

    #[test]
    fn handles_missing_extension() {
        assert_eq!(
            parse_path_template("~/Music/show"),
            parsed("~/Music", "show")
        );
    }

    #[test]
    fn joins_folder_and_filename_with_the_format_token() {
        assert_eq!(
            compose_path_template("~/Music", "show"),
            "~/Music/show.{format}"
        );
    }

    #[test]
    fn trims_trailing_slashes_from_folder() {
        assert_eq!(
            compose_path_template("~/Music/", "show"),
            "~/Music/show.{format}"
        );
    }

    #[test]
    fn falls_back_to_recording_when_filename_is_empty_or_whitespace() {
        assert_eq!(
            compose_path_template("~/Music", ""),
            "~/Music/recording.{format}"
        );
        assert_eq!(
            compose_path_template("~/Music", "   "),
            "~/Music/recording.{format}"
        );
    }

    #[test]
    fn omits_the_leading_slash_when_folder_is_empty() {
        assert_eq!(compose_path_template("", "show"), "show.{format}");
    }

    #[test]
    fn round_trips_through_parse_and_compose() {
        let original = "~/Music/Recordings/my.show.{format}";
        let ParsedPathTemplate { folder, filename } = parse_path_template(original);
        assert_eq!(compose_path_template(&folder, &filename), original);
    }

    // What the regular expressions of `path-template.ts` do with the rest.

    #[test]
    fn the_format_token_is_an_extension_in_any_case_and_only_at_the_end() {
        for (template, filename) in [
            ("show.{FORMAT}", "show"),
            ("{date}-{format}", "{date}-{format}"),
            ("show.{format}.mp3", "show.{format}"),
            ("show.{date}", "show.{date}"),
            ("show.", "show."),
            (".mp3", ""),
            ("é{format}", "é{format}"),
        ] {
            assert_eq!(
                parse_path_template(template).filename,
                filename,
                "{template}"
            );
        }
    }

    /// The root of an absolute path, on every system.
    const ROOT: &str = if cfg!(windows) { "C:/" } else { "/" };

    fn started() -> DateTime {
        jiff::civil::date(2026, 12, 27).at(20, 3, 9, 0)
    }

    /// The path in `/` or `C:/` of the first file with this template there.
    fn path(template: &str) -> String {
        let file_path = FilePath::new(&format!("{ROOT}{template}"), "opus", started()).unwrap();
        let path = file_path.numbered(1);
        let path = path.strip_prefix(ROOT).unwrap().to_str().unwrap();
        path.replace('\\', "/")
    }

    #[test]
    fn a_file_fills_in_the_tokens() {
        assert_eq!(
            path("recordings/show-{date}-{time}.{format}"),
            "recordings/show-2026-12-27-20-03-09.opus"
        );
        // The Electron app only filled in the first of each.
        assert_eq!(
            path("{date}/{format}/{date} {date}.{format}"),
            "2026-12-27/opus/2026-12-27 2026-12-27.opus"
        );
    }

    #[test]
    fn the_extension_is_the_one_of_the_format() {
        assert_eq!(path("a/show.mp3"), "a/show.opus");
        assert_eq!(path("a/show"), "a/show.opus");
        // A case of the Electron app, which left it without an extension.
        assert_eq!(path("a/{date}-{format}"), "a/2026-12-27-opus.opus");
    }

    #[test]
    fn only_the_folders_from_the_first_token_on_are_made() {
        for (template, folder, subfolders) in [
            ("a/b/show", "a/b", vec![]),
            ("a/{date}/b/show", "a", vec!["2026-12-27", "b"]),
            ("a//Show {date}/show", "a", vec!["Show 2026-12-27"]),
            ("{date}/show", "", vec!["2026-12-27"]),
            ("show", "", vec![]),
        ] {
            let file_path = FilePath::new(&format!("{ROOT}{template}"), "mp3", started()).unwrap();
            assert_eq!(file_path.folder, Path::new(ROOT).join(folder), "{template}");
            assert_eq!(file_path.subfolders, subfolders, "{template}");
        }
    }

    #[test]
    fn a_leading_tilde_is_the_home_folder() {
        let file_path = FilePath::new("~/Music/show.{format}", "mp3", started()).unwrap();

        let home = env::home_dir().unwrap();
        assert_eq!(file_path.numbered(1), home.join("Music").join("show.mp3"));
    }

    #[test]
    fn a_template_without_a_whole_folder_has_no_path() {
        for template in ["show.{format}", "Music/show.{format}", "", "{date}/show"] {
            assert_eq!(
                FilePath::new(template, "mp3", started()),
                None,
                "{template}"
            );
        }
    }

    #[test]
    fn a_name_is_one_that_windows_takes_too() {
        for (name, expected) in [
            ("AC/DC", "AC_DC"),
            ("What? <\"A*B\"|C:\\D>", "What_ __A_B__C__D_"),
            ("tab\tand\nline", "tab_and_line"),
            ("..", "recording"),
            ("  Show. .", "Show"),
            ("", "recording"),
            ("CON", "_CON"),
            ("nul.show", "_nul.show"),
            ("com1", "_com1"),
            ("LPT² .x", "_LPT² .x"),
            ("COM10", "COM10"),
            ("Console", "Console"),
        ] {
            assert_eq!(file_name(name), expected, "{name:?}");
        }
    }

    #[test]
    fn a_folder_with_a_token_leads_nowhere_else() {
        assert_eq!(
            path("a/{date}/../../show"),
            "a/2026-12-27/recording/recording/show.opus"
        );
    }

    #[test]
    fn a_long_name_is_cut_at_a_character() {
        for character in ["a", "é", "☃", "🎙"] {
            let name = file_name(&character.repeat(300));

            assert!((226..=230).contains(&name.len()), "{}", name.len());
            assert!(name.ends_with(character));
        }
        let file_path = FilePath {
            folder: ROOT.into(),
            subfolders: Vec::new(),
            name: "a".repeat(MAX_NAME_BYTES),
            extension: "flac",
        };
        let longest = file_path.numbered(u32::MAX);
        assert!(longest.file_name().unwrap().len() <= 255);
    }
}
