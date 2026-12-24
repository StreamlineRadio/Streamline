//! `modules/bundled.toml`: the built-in modules that ship with the app. A built-in is not a
//! package yet (PKG-05), so until it is, the id is all the host knows of it.

use serde::Deserialize;
use streamline_plugin_api::ModuleId;

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum BundledError {
    #[error("bundled.toml is refused: {0}")]
    Invalid(String),
    #[error("bundled.toml has {0}, which is not in `streamline.*`, the ids of built-in modules")]
    NotReserved(ModuleId),
    #[error("bundled.toml has {0} twice")]
    Twice(ModuleId),
}

/// The ids of the built-in modules, in the order the file has them.
#[derive(Debug, Clone, PartialEq)]
pub struct Bundled {
    ids: Vec<ModuleId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    modules: Vec<ModuleId>,
}

impl Bundled {
    /// Reads the text of `bundled.toml`.
    pub fn parse(text: &str) -> Result<Bundled, BundledError> {
        let File { modules } =
            toml::from_str(text).map_err(|err| BundledError::Invalid(err.to_string()))?;
        for (position, id) in modules.iter().enumerate() {
            if !id.is_reserved() {
                return Err(BundledError::NotReserved(id.clone()));
            }
            if modules[..position].contains(id) {
                return Err(BundledError::Twice(id.clone()));
            }
        }
        Ok(Bundled { ids: modules })
    }

    pub fn ids(&self) -> &[ModuleId] {
        &self.ids
    }

    pub fn contains(&self, id: &ModuleId) -> bool {
        self.ids.contains(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    fn id(text: &str) -> ModuleId {
        text.parse().unwrap()
    }

    #[test]
    fn the_ids_come_in_the_order_of_the_file() {
        let bundled =
            Bundled::parse(r#"modules = ["streamline.queue", "streamline.deck"]"#).unwrap();

        assert_eq!(
            bundled.ids(),
            [id("streamline.queue"), id("streamline.deck")]
        );
        assert!(bundled.contains(&id("streamline.deck")));
        assert!(!bundled.contains(&id("streamline.library")));
    }

    #[test]
    fn a_file_without_modules_is_a_file_with_none() {
        assert_eq!(Bundled::parse("modules = []").unwrap().ids(), []);
    }

    #[test]
    fn a_file_that_is_not_what_the_host_expects_is_refused() {
        for text in [
            "",
            "modules = \"streamline.deck\"",
            "modules = [1]",
            "modules = [\"Streamline.deck\"]",
            "modules = [\"deck\"]",
            "modules = []\nother = 1",
            "this is not toml",
        ] {
            assert!(
                matches!(Bundled::parse(text), Err(BundledError::Invalid(_))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn an_id_outside_streamline_is_refused_because_only_built_ins_and_official_plugins_have_one() {
        let refused = Bundled::parse(r#"modules = ["streamline.deck", "com.alice.jingles"]"#);

        assert_eq!(
            refused,
            Err(BundledError::NotReserved(id("com.alice.jingles")))
        );
    }

    #[test]
    fn an_id_twice_is_refused() {
        let refused = Bundled::parse(r#"modules = ["streamline.deck", "streamline.deck"]"#);

        assert_eq!(refused, Err(BundledError::Twice(id("streamline.deck"))));
    }

    /// A built-in module is a folder in `modules/`, and the app only knows the ones the file has.
    #[test]
    fn the_file_of_the_app_has_every_built_in_module_that_has_a_folder() {
        let modules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules");
        let bundled =
            Bundled::parse(&fs::read_to_string(modules.join("bundled.toml")).unwrap()).unwrap();
        let folders: BTreeSet<String> = fs::read_dir(&modules)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.path().is_dir())
            .map(|entry| format!("streamline.{}", entry.file_name().to_str().unwrap()))
            .collect();

        let listed: BTreeSet<String> = bundled.ids().iter().map(ToString::to_string).collect();

        assert_eq!(listed, folders);
    }
}
