//! The manifests in the pages about plugins, as an author copies them.

use streamline_plugin_api::{Manifest, interfaces};

const MANIFEST_PAGE: &str = include_str!("../../../docs/plugins/manifest.md");
const PAGES: [(&str, &str); 4] = [
    ("manifest.md", MANIFEST_PAGE),
    (
        "interfaces.md",
        include_str!("../../../docs/plugins/interfaces.md"),
    ),
    (
        "own-interfaces.md",
        include_str!("../../../docs/plugins/own-interfaces.md"),
    ),
    ("ui.md", include_str!("../../../docs/plugins/ui.md")),
];

/// What a block that is only a part of a manifest goes with.
const REST: &str = r#"
id = "com.alice.jingles"
name = "Jingles"
version = "1.0.0"
author = "Alice"
hostApi = "^1.1.0"
kind = "window"

[ui]
defaultSize = { width = 480, height = 320 }
"#;

fn toml_blocks(page: &str) -> impl Iterator<Item = &str> {
    page.split("```toml\n")
        .skip(1)
        .map(|rest| rest.split_once("```").expect("the block ends").0)
}

/// Fields go above the first table, and tables below the last one.
fn whole(block: &str) -> String {
    if block.starts_with("id = ") {
        block.to_owned()
    } else if block.starts_with('[') {
        format!("{REST}{block}")
    } else {
        format!("{block}{REST}")
    }
}

#[test]
fn every_manifest_in_the_docs_is_accepted() {
    let app_has = interfaces::all().map(|(interface, _)| interface);
    for (page, text) in PAGES {
        assert!(toml_blocks(text).next().is_some(), "no TOML in {page}");
        for block in toml_blocks(text) {
            let manifest = Manifest::parse(&whole(block))
                .unwrap_or_else(|err| panic!("{page}: {err}\n{block}"));
            for requirement in &manifest.requires {
                let interface = &requirement.interface;
                assert!(
                    !interface.is_of_the_app() || app_has.contains(interface),
                    "{page}: the app has no {interface}"
                );
            }
        }
    }
}

#[test]
fn the_page_about_the_manifest_starts_with_a_whole_one() {
    let block = toml_blocks(MANIFEST_PAGE).next().unwrap();

    let manifest = Manifest::parse(block).unwrap_or_else(|err| panic!("{err}\n{block}"));

    assert_eq!(manifest.name.in_language("nl"), "Deuntjes");
    assert!(manifest.homepage.is_some());
    assert!(manifest.ui.is_some());
    assert!(!manifest.implements.is_empty());
    assert!(!manifest.requires.is_empty());
}
