//! The format has to fit the modules there are. These manifests are written for this test: the
//! packages of the built-in modules bring their own once they load as plugins.

use streamline_plugin_api::{Access, Manifest, SettingKind};

const DECK: &str = include_str!("built_in_modules/streamline.deck.toml");
const LIBRARY: &str = include_str!("built_in_modules/streamline.library.toml");
const ENCODERS: &str = include_str!("built_in_modules/streamline.encoders.toml");
const LOCAL_OUTPUT: &str = include_str!("built_in_modules/streamline.local-output.toml");

fn read(text: &str) -> Manifest {
    Manifest::parse(text).unwrap_or_else(|err| panic!("{err}\n{text}"))
}

#[test]
fn every_built_in_module_has_a_reserved_id_and_a_window() {
    for (text, id, singleton) in [
        (DECK, "streamline.deck", false),
        (LIBRARY, "streamline.library", true),
        (ENCODERS, "streamline.encoders", true),
        (LOCAL_OUTPUT, "streamline.local-output", false),
    ] {
        let manifest = read(text);

        assert_eq!(manifest.id.as_str(), id);
        assert!(manifest.id.is_reserved());
        assert_eq!(manifest.singleton, singleton, "{id}");
        assert!(manifest.ui.unwrap().popout, "{id}");
    }
}

#[test]
fn the_library_shares_all_its_settings_but_the_compact_view() {
    let library = read(LIBRARY);

    let settings: Vec<_> = library
        .settings
        .iter()
        .map(|setting| {
            (
                setting.key.as_str(),
                setting.label.in_language("nl"),
                setting.kind.clone(),
                library.shares(setting),
            )
        })
        .collect();

    assert_eq!(
        settings,
        [
            (
                "askBeforeRemovingFromFolder",
                "Vragen voor het uit een map halen",
                SettingKind::Switch { default: true },
                true
            ),
            (
                "checkAllMediaAtStart",
                "Alle media controleren als Streamline start",
                SettingKind::Switch { default: false },
                true
            ),
            (
                "compactView",
                "Compacte weergave",
                SettingKind::Switch { default: false },
                false
            ),
        ]
    );
}

#[test]
fn the_encoders_read_what_plays() {
    let encoders = read(ENCODERS);

    let [now_playing] = &encoders.requires[..] else {
        panic!("one interface");
    };
    assert_eq!(
        now_playing.interface.to_string(),
        "streamline:now-playing-source@1"
    );
    assert_eq!(now_playing.access, Access::Read);
    assert!(encoders.settings.is_empty());
}
