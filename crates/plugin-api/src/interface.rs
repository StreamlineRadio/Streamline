use std::fmt;
use std::str::FromStr;

use semver::Version;
use serde::Deserialize;

/// An interface between modules with its major version, such as `streamline:deck@1`.
///
/// Its calls are a WIT package of the same name (ADR 0002) with plain data only. The module that
/// implements it exports `commands`. A module that calls it imports `client`: the same functions,
/// with the instance to call as their first parameter. All of them give a `result` with the
/// `call-error` of `streamline:host/types`.
///
/// Within a major version an interface only grows, so a manifest names no minor version and
/// modules of every minor version work together. What the newer one has and the older one doesn't
/// is missing: a command of it is unsupported, and a field of it is not in the state. Another
/// major version is another interface.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct InterfaceId {
    /// The namespace and the name, `streamline:deck`.
    package: String,
    major: u32,
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error(
    "{0:?} is not an interface such as \"acme:playlist@1\": a namespace and a name in lowercase \
     words with hyphens between them, and a major version from 1, {max} characters at most",
    max = InterfaceId::MAX_LENGTH
)]
pub struct InvalidInterfaceId(pub String);

impl InterfaceId {
    pub const MAX_LENGTH: usize = 100;

    /// The WIT interface that a module which implements this one exports. The runtime takes any
    /// version with the same major for it.
    pub fn commands_export(&self) -> String {
        format!("{}/commands@{}.0.0", self.package, self.major)
    }

    /// The WIT interface that a module which calls this one imports. The runtime takes any
    /// version with the same major for it.
    pub fn client_import(&self) -> String {
        format!("{}/client@{}.0.0", self.package, self.major)
    }

    /// The interface whose client a module imports under this name, in any minor version.
    pub fn of_client_import(name: &str) -> Option<InterfaceId> {
        let (package, version) = name.split_once("/client@")?;
        let major = Version::parse(version).ok()?.major;
        format!("{package}@{major}").parse().ok()
    }

    /// Whether they are major versions of the same interface.
    pub fn is_version_of(&self, other: &InterfaceId) -> bool {
        self.package == other.package
    }
}

impl FromStr for InterfaceId {
    type Err = InvalidInterfaceId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parts = text.split_once('@').and_then(|(package, version)| {
            let (namespace, name) = package.split_once(':')?;
            let major = version.parse().ok()?;
            // Only the shortest way to write a version is one, so not "01" or "+1".
            let is_version = major > 0 && version == u32::to_string(&major);
            (is_wit_name(namespace)
                && is_wit_name(name)
                && is_version
                && text.len() <= InterfaceId::MAX_LENGTH)
                .then_some((package, major))
        });
        match parts {
            Some((package, major)) => Ok(InterfaceId {
                package: package.to_owned(),
                major,
            }),
            None => Err(InvalidInterfaceId(text.to_owned())),
        }
    }
}

impl TryFrom<String> for InterfaceId {
    type Error = InvalidInterfaceId;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl fmt::Display for InterfaceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}@{}", self.package, self.major)
    }
}

/// Words of lowercase letters and digits that start with a letter, with a hyphen between them.
fn is_wit_name(text: &str) -> bool {
    text.split('-').all(|word| {
        word.starts_with(|first: char| first.is_ascii_lowercase())
            && word
                .chars()
                .all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit())
    })
}

/// What a module may do with the instances of other modules that have an interface. It may always
/// do everything with its own instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Access {
    /// Read and follow their state.
    Read,
    /// Call their commands, and everything that `Read` gives.
    Control,
}

impl Access {
    pub fn includes(self, needed: Access) -> bool {
        self == Access::Control || needed == Access::Read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interface_has_a_namespace_a_name_and_a_major_version() {
        for text in [
            "streamline:deck@1",
            "streamline:now-playing-source@1",
            "acme:mixer2@12",
        ] {
            assert_eq!(text.parse::<InterfaceId>().unwrap().to_string(), text);
        }
    }

    #[test]
    fn a_text_that_is_not_an_interface_is_refused() {
        for text in [
            "",
            "deck",
            "deck@1",
            "streamline:deck",
            "streamline:deck@",
            "streamline:deck@0",
            "streamline:deck@01",
            "streamline:deck@+1",
            "streamline:deck@1.2",
            "streamline:deck@v1",
            "streamline:deck@99999999999",
            "streamline:deck@1@1",
            "streamline:deck@1 ",
            ":deck@1",
            "streamline:@1",
            "streamline:Deck@1",
            "streamline:-deck@1",
            "streamline:deck-@1",
            "streamline:now--playing@1",
            "streamline:2deck@1",
            "streamline:deck:a@1",
            "com.acme:deck@1",
            "streamline:décor@1",
        ] {
            assert_eq!(
                text.parse::<InterfaceId>(),
                Err(InvalidInterfaceId(text.to_owned()))
            );
        }
    }

    #[test]
    fn an_interface_has_a_maximum_length() {
        let of_length = |length: usize| format!("acme:{}@1", "a".repeat(length - 7));

        assert!(of_length(100).parse::<InterfaceId>().is_ok());
        assert!(of_length(101).parse::<InterfaceId>().is_err());
    }

    #[test]
    fn a_module_exports_the_commands_of_an_interface_and_imports_its_client() {
        let deck: InterfaceId = "streamline:deck@2".parse().unwrap();

        assert_eq!(deck.commands_export(), "streamline:deck/commands@2.0.0");
        assert_eq!(deck.client_import(), "streamline:deck/client@2.0.0");
    }

    #[test]
    fn the_name_of_a_client_import_tells_its_interface() {
        let deck: InterfaceId = "streamline:deck@2".parse().unwrap();

        for name in [&deck.client_import(), "streamline:deck/client@2.7.1"] {
            assert_eq!(InterfaceId::of_client_import(name), Some(deck.clone()));
        }
        for name in [
            "streamline:deck/commands@2.0.0",
            "streamline:deck/client",
            "streamline:deck/client@2",
            "streamline:deck/client@0.1.0",
            "wasi:cli/exit@0.2.0",
        ] {
            assert_eq!(InterfaceId::of_client_import(name), None, "{name}");
        }
    }

    #[test]
    fn major_versions_of_an_interface_belong_together() {
        let interface = |text: &str| text.parse::<InterfaceId>().unwrap();
        let deck = interface("streamline:deck@1");

        assert!(deck.is_version_of(&interface("streamline:deck@2")));
        assert!(!deck.is_version_of(&interface("acme:deck@1")));
    }

    #[test]
    fn control_gives_everything_that_read_gives() {
        assert!(Access::Control.includes(Access::Read));
        assert!(Access::Control.includes(Access::Control));
        assert!(Access::Read.includes(Access::Read));
        assert!(!Access::Read.includes(Access::Control));
    }
}
