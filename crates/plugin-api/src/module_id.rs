use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

/// The id of a module, such as `com.alice.jingles`: the publisher and a name. It is stored in
/// layouts and names files, so it holds nothing but lowercase letters, digits, hyphens and dots.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct ModuleId(String);

#[derive(Debug, PartialEq, thiserror::Error)]
#[error(
    "{0:?} is not a module id such as \"com.alice.jingles\": a publisher and a name with a dot \
     between them, in lowercase letters, digits and hyphens, {max} characters at most, that \
     doesn't start with a device name of Windows such as \"aux.\" or \"com1.\"",
    max = ModuleId::MAX_LENGTH
)]
pub struct InvalidModuleId(pub String);

impl ModuleId {
    pub const MAX_LENGTH: usize = 100;

    /// Whether the id is one of `streamline.*`, which only built-in modules and official plugins
    /// may have. A manifest can't prove that it is one of those, so who loads a package has to
    /// ask this and check where the package comes from.
    pub fn is_reserved(&self) -> bool {
        self.0.starts_with("streamline.")
    }

    /// The publisher: the id without the name at its end. The interfaces that the module brings have
    /// it in their name.
    pub fn maker(&self) -> &str {
        let (maker, _) = self.0.rsplit_once('.').expect("it was checked");
        maker
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ModuleId {
    type Error = InvalidModuleId;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let is_id = text.len() <= ModuleId::MAX_LENGTH
            && text.split('.').all(is_id_part)
            && text
                .split_once('.')
                .is_some_and(|(publisher, _)| !is_windows_device(publisher));
        if is_id {
            Ok(ModuleId(text))
        } else {
            Err(InvalidModuleId(text))
        }
    }
}

impl FromStr for ModuleId {
    type Err = InvalidModuleId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.to_owned().try_into()
    }
}

impl fmt::Display for ModuleId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Lowercase letters, digits and hyphens, without a hyphen at the start or the end.
pub(crate) fn is_id_part(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('-')
        && !part.ends_with('-')
        && part
            .chars()
            .all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '-')
}

/// Whether Windows takes this for a device, as it does with a file or folder that has such a name in
/// front of its first dot. The name has to be in lowercase.
pub fn is_windows_device(name: &str) -> bool {
    let is_port = |port: &str| {
        name.strip_prefix(port)
            .is_some_and(|number| number.len() == 1 && number.as_bytes()[0].is_ascii_digit())
    };
    matches!(name, "con" | "prn" | "aux" | "nul") || is_port("com") || is_port("lpt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_has_a_publisher_and_a_name() {
        for text in [
            "streamline.deck",
            "streamline.local-output",
            "com.alice.jingles",
            "com.7digital.player2",
        ] {
            let id: ModuleId = text.parse().unwrap();

            assert_eq!(id.as_str(), text);
            assert_eq!(id.to_string(), text);
        }
    }

    #[test]
    fn a_text_that_is_not_an_id_is_refused() {
        let too_long = format!("acme.{}", "a".repeat(ModuleId::MAX_LENGTH));
        for text in [
            "",
            ".",
            "acme.",
            ".deck",
            "acme..deck",
            "Acme.deck",
            "acme.my_deck",
            "acme.my deck",
            "acme.-deck",
            "acme.deck-",
            "acme.déck",
            "acme/deck",
            "acme.deck/..",
            "../acme.deck",
            "acme.deck\n",
            &too_long,
        ] {
            assert_eq!(
                text.parse::<ModuleId>(),
                Err(InvalidModuleId(text.to_owned()))
            );
        }
    }

    /// The import of a layout reads these two as the ids that `streamline.deck` and
    /// `streamline.library` had before, so a module with one would open as the built-in one.
    #[test]
    fn the_older_ids_of_built_in_modules_are_refused() {
        for text in ["deck", "library"] {
            assert_eq!(
                text.parse::<ModuleId>(),
                Err(InvalidModuleId(text.to_owned()))
            );
        }
    }

    #[test]
    fn an_id_that_windows_cannot_make_a_folder_for_is_refused() {
        for text in [
            "con.jingles",
            "prn.jingles",
            "aux.mixer",
            "nul.x",
            "com0.alice",
            "com1.alice",
            "lpt9.alice.jingles",
        ] {
            assert_eq!(
                text.parse::<ModuleId>(),
                Err(InvalidModuleId(text.to_owned()))
            );
        }
        for text in [
            "com.alice.aux",
            "com10.alice",
            "comb.alice",
            "console.alice",
            "lpt.alice",
            "aux-in.alice",
        ] {
            assert!(text.parse::<ModuleId>().is_ok(), "{text}");
        }
    }

    #[test]
    fn the_maker_is_the_id_without_its_last_part() {
        for (id, maker) in [
            ("com.alice.jingles", "com.alice"),
            ("acme.deck", "acme"),
            ("streamline.local-output", "streamline"),
        ] {
            assert_eq!(id.parse::<ModuleId>().unwrap().maker(), maker);
        }
    }

    #[test]
    fn only_ids_of_the_streamline_publisher_are_reserved() {
        let is_reserved = |text: &str| text.parse::<ModuleId>().unwrap().is_reserved();

        assert!(is_reserved("streamline.deck"));
        assert!(is_reserved("streamline.soundboard"));
        assert!(!is_reserved("streamliner.deck"));
        assert!(!is_reserved("com.streamline.deck"));
    }
}
