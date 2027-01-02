//! `modules/bundled.toml`: the built-in modules that ship with the app. A built-in is not a
//! package yet (PKG-05), so until it is, its id and its actions are all the host knows of it.

use std::collections::HashMap;

use serde::Deserialize;
use streamline_plugin_api::{Action, ModuleId, check_actions};

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum BundledError {
    #[error("bundled.toml is refused: {0}")]
    Invalid(String),
    #[error("bundled.toml has {0}, which is not in `streamline.*`, the ids of built-in modules")]
    NotReserved(ModuleId),
    #[error("bundled.toml has {0} twice")]
    Twice(ModuleId),
    #[error("bundled.toml has actions of {0}, which is not in `modules`")]
    ActionsOfNoModule(String),
}

/// The built-in modules, in the order the file has them.
#[derive(Debug, Clone, PartialEq)]
pub struct Bundled {
    ids: Vec<ModuleId>,
    /// By module id.
    actions: HashMap<String, Vec<Action>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    modules: Vec<ModuleId>,
    /// Those that the manifest of each module would have.
    #[serde(default)]
    actions: HashMap<String, Vec<Action>>,
}

impl Bundled {
    /// Reads the text of `bundled.toml`.
    pub fn parse(text: &str) -> Result<Bundled, BundledError> {
        let File { modules, actions } =
            toml::from_str(text).map_err(|err| BundledError::Invalid(err.to_string()))?;
        for (position, id) in modules.iter().enumerate() {
            if !id.is_reserved() {
                return Err(BundledError::NotReserved(id.clone()));
            }
            if modules[..position].contains(id) {
                return Err(BundledError::Twice(id.clone()));
            }
        }
        for (module_id, actions) in &actions {
            if !modules.iter().any(|id| id.as_str() == module_id) {
                return Err(BundledError::ActionsOfNoModule(module_id.clone()));
            }
            check_actions(actions)
                .map_err(|problem| BundledError::Invalid(format!("{module_id}: {problem}")))?;
        }
        Ok(Bundled {
            ids: modules,
            actions,
        })
    }

    pub fn ids(&self) -> &[ModuleId] {
        &self.ids
    }

    pub fn contains(&self, id: &ModuleId) -> bool {
        self.ids.contains(id)
    }

    /// What the user can give a key, of this module.
    pub fn actions(&self, module_id: &str) -> &[Action] {
        self.actions.get(module_id).map_or(&[], Vec::as_slice)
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

    /// As the manifest of the module would have it, with the id of the module in the name of the table.
    #[test]
    fn a_built_in_module_has_its_actions_in_the_file() {
        let bundled = Bundled::parse(
            r#"
modules = ["streamline.deck", "streamline.microphone"]

[[actions."streamline.microphone"]]
id = "talk"
label = { en = "Talk", nl = "Praten" }
interface = "streamline:microphone@1"
command = "pttDown"
releaseCommand = "pttUp"
"#,
        )
        .unwrap();

        let [talk] = bundled.actions("streamline.microphone") else {
            panic!("one action");
        };
        assert_eq!(talk.label.in_language("nl"), "Praten");
        assert_eq!(talk.commands().collect::<Vec<_>>(), ["pttDown", "pttUp"]);
        assert_eq!(bundled.actions("streamline.deck"), []);
    }

    #[test]
    fn the_actions_in_the_file_are_checked() {
        let refusal = |module: &str, command: &str| {
            let text = format!(
                "modules = [\"streamline.deck\"]\n\
                 [[actions.\"{module}\"]]\nid = \"play\"\nlabel = \"Play\"\n\
                 interface = \"streamline:deck@1\"\ncommand = \"{command}\"\n"
            );
            Bundled::parse(&text).map_err(|err| err.to_string())
        };

        assert!(refusal("streamline.deck", "play").is_ok());
        for (module, command, expected) in [
            ("streamline.deck", "plya", "has no command `plya`"),
            (
                "streamline.deck",
                "load",
                "the action play: `load` of streamline:deck@1 needs arguments",
            ),
            (
                "streamline.queue",
                "play",
                "streamline.queue, which is not in `modules`",
            ),
        ] {
            let problem = refusal(module, command).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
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
