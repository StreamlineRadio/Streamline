//! The format has to fit the modules there are. These manifests are written for this test: the
//! packages of the built-in modules bring their own once they load as plugins.

use streamline_plugin_api::{Access, Connect, Manifest, SettingKind, Target, interfaces};

const DECK: &str = include_str!("built_in_modules/streamline.deck.toml");
const LIBRARY: &str = include_str!("built_in_modules/streamline.library.toml");
const ENCODERS: &str = include_str!("built_in_modules/streamline.encoders.toml");
const LOCAL_OUTPUT: &str = include_str!("built_in_modules/streamline.local-output.toml");
const MICROPHONE: &str = include_str!("built_in_modules/streamline.microphone.toml");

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
        (MICROPHONE, "streamline.microphone", false),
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

/// What its DJ hears has sound before the button is down. So it says itself where that goes, or it would
/// be in every Local Output.
#[test]
fn a_microphone_goes_on_air_and_its_dj_hears_it_in_one_local_output_or_nowhere() {
    let microphone = read(MICROPHONE);

    let implemented = microphone.implements.iter().map(ToString::to_string);
    assert_eq!(implemented.collect::<Vec<_>>(), [interfaces::MICROPHONE]);
    let ports = microphone.ports.iter();
    let ports: Vec<_> = ports
        .map(|port| (port.name.as_str(), port.connect.clone().unwrap()))
        .collect();
    let target = |text: &str| text.parse::<Target>().unwrap();
    assert_eq!(
        ports,
        [
            ("out", Connect::All(vec![target("host:master")])),
            (
                "monitor",
                Connect::FirstOf {
                    first_of: vec![target("streamline.local-output")],
                    otherwise: vec![Target::Nothing],
                }
            ),
        ]
    );
}
