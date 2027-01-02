//! The program as an author uses it: in a folder, with a command.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use streamline_test_module::{SONG_LIST_MANIFEST, SONG_LIST_WASM};
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const TOOL: &str = env!("CARGO_BIN_EXE_streamline-plugin");
const CARGO_LOCK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock");
const TEMPLATE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/template");
const PAGE_TEMPLATE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/template-page");

/// What the program says, when it succeeds and when it doesn't.
fn run(folder: &Path, arguments: &[&str]) -> Result<String, String> {
    run_with(folder, arguments, &[])
}

fn run_with(
    folder: &Path,
    arguments: &[&str],
    variables: &[(&str, &str)],
) -> Result<String, String> {
    let output = Command::new(TOOL)
        .args(arguments)
        .current_dir(folder)
        .envs(variables.iter().copied())
        .output()
        .unwrap();
    let said = |bytes| String::from_utf8(bytes).unwrap();
    if output.status.success() {
        Ok(said(output.stdout))
    } else {
        Err(said(output.stderr))
    }
}

#[track_caller]
fn assert_refused(done: Result<String, String>, expected: &[&str]) {
    let problem = done.expect_err("it is accepted");
    for part in expected {
        assert!(problem.contains(part), "no {part:?} in: {problem}");
    }
    assert!(problem.contains("error: "), "{problem}");
    assert!(!problem.contains("panicked"), "{problem}");
}

/// The files in a folder by their path in it, with `/` on every system.
fn files_in(folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if path.is_dir() {
            files.extend(files_in(&path).iter().map(|file| format!("{name}/{file}")));
        } else {
            files.push(name);
        }
    }
    files.sort();
    files
}

const MANIFEST: &str = r#"id = "com.alice.clock"
name = "Clock"
version = "1.2.0"
author = "Alice"
hostApi = "^1.0.0"
kind = "window"

[ui]
defaultSize = { width = 360, height = 240 }
"#;

/// A plugin that needs neither Cargo nor pnpm.
fn clock() -> TempDir {
    let project = tempfile::tempdir().unwrap();
    write(&project, "manifest.toml", MANIFEST);
    write(&project, "ui/index.js", "export const mount = () => {};");
    write(&project, "ui/messages/en.json", "{}");
    project
}

const CLOCK: &str = "dist/com.alice.clock-1.2.0.slplugin";

fn write(project: &TempDir, file: &str, text: &str) {
    let path = project.path().join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn a_new_plugin_has_the_names_of_its_author() {
    let folder = tempfile::tempdir().unwrap();

    let said = run(folder.path(), &["new", "io.github.alice-b.jingle-box"]).unwrap();

    assert!(said.contains("cd jingle-box"), "{said}");
    let project = folder.path().join("jingle-box");
    let text = |file: &str| fs::read_to_string(project.join(file)).unwrap();
    for (file, expected) in [
        ("manifest.toml", "id = \"io.github.alice-b.jingle-box\""),
        ("manifest.toml", "name = \"Jingle box\""),
        (
            "manifest.toml",
            "\"io.github.alice-b:jingle-box-counter@1\"",
        ),
        (
            "interfaces/counter.wit",
            "package io-github-alice-b:jingle-box-counter@1.0.0;",
        ),
        (
            "src/lib.rs",
            "exports::io_github_alice_b::jingle_box_counter::commands",
        ),
        ("Cargo.toml", "name = \"jingle-box-logic\""),
        ("ui/package.json", "\"jingle-box-ui\""),
        (
            "ui/src/App.svelte",
            "'io.github.alice-b:jingle-box-counter@1'",
        ),
        ("README.md", "# Jingle box"),
    ] {
        assert!(text(file).contains(expected), "{file}:\n{}", text(file));
    }
    for file in files_in(&project) {
        for word in [
            "example",
            "my-plugin",
            "my_plugin",
            "My plugin",
            "workspace:",
        ] {
            assert!(!text(&file).contains(word), "{word} in {file}");
        }
    }
    let is_fine = run(&project, &["validate"]).unwrap();
    assert!(
        is_fine.contains("io.github.alice-b.jingle-box"),
        "{is_fine}"
    );
}

/// The paths are those of this repository, because nothing is on crates.io or npm yet.
#[test]
fn a_new_plugin_finds_the_toolkits() {
    let folder = tempfile::tempdir().unwrap();
    run(folder.path(), &["new", "com.alice.jingles"]).unwrap();

    let toolkit = |file: &str, start: &str| {
        let text = fs::read_to_string(folder.path().join("jingles").join(file)).unwrap();
        let (_, rest) = text.split_once(start).unwrap();
        PathBuf::from(rest.split_once('"').unwrap().0)
    };
    let rust = toolkit("Cargo.toml", "streamline-sdk = { path = \"");
    let components = toolkit("ui/package.json", "\"@streamline/components\": \"link:");
    for (toolkit, file) in [(rust, "Cargo.toml"), (components, "package.json")] {
        assert!(
            toolkit.is_absolute() && toolkit.join(file).exists(),
            "{toolkit:?}"
        );
    }
}

/// The files of a template, without what a build leaves behind.
fn template_files(template: &str) -> Vec<String> {
    let is_made = |file: &String| {
        ["node_modules/", "dist/"]
            .iter()
            .any(|it| file.contains(it))
    };
    let mut files = files_in(Path::new(template));
    files.retain(|file| !is_made(file));
    files
}

#[test]
fn a_new_plugin_has_every_file_of_the_template() {
    let folder = tempfile::tempdir().unwrap();
    run(folder.path(), &["new", "com.alice.jingles"]).unwrap();

    assert_eq!(
        files_in(&folder.path().join("jingles")),
        template_files(TEMPLATE)
    );
}

/// The window is in the e2e tests of the app, so here a script takes its place.
#[test]
fn a_new_plugin_that_is_only_a_page_has_no_logic_and_no_interface() {
    let folder = tempfile::tempdir().unwrap();

    let said = run(
        folder.path(),
        &["new", "com.alice.jingle-box", "--page-only"],
    )
    .unwrap();

    assert!(said.contains("cd jingle-box"), "{said}");
    let project = folder.path().join("jingle-box");
    let files = files_in(&project);
    assert_eq!(files, template_files(PAGE_TEMPLATE));
    let is_logic = |file: &String| file.ends_with(".rs") || file.ends_with(".wit");
    assert!(!files.iter().any(is_logic), "{files:?}");
    assert!(!files.contains(&"Cargo.toml".to_owned()));
    let text = |file: &str| fs::read_to_string(project.join(file)).unwrap();
    for (file, expected) in [
        ("manifest.toml", "id = \"com.alice.jingle-box\""),
        ("manifest.toml", "name = \"Jingle box\""),
        ("manifest.toml", "author = \"Alice\""),
        ("ui/package.json", "\"jingle-box-ui\""),
        ("README.md", "# Jingle box"),
    ] {
        assert!(text(file).contains(expected), "{file}:\n{}", text(file));
    }
    assert!(!text("manifest.toml").contains("implements"));
    for file in &files {
        for word in [
            "example",
            "my-plugin",
            "my_plugin",
            "My plugin",
            "workspace:",
        ] {
            assert!(!text(file).contains(word), "{word} in {file}");
        }
    }

    fs::remove_dir_all(project.join("ui")).unwrap();
    fs::create_dir(project.join("ui")).unwrap();
    fs::write(
        project.join("ui/index.js"),
        "export const mount = () => {};",
    )
    .unwrap();
    run(&project, &["pack"]).unwrap();
    let said = run(
        &project,
        &["validate", "dist/com.alice.jingle-box-0.1.0.slplugin"],
    )
    .unwrap();
    assert!(said.contains("is fine: com.alice.jingle-box"), "{said}");
}

/// Without logic there is no name in WIT or Rust.
#[test]
fn a_page_can_have_an_id_that_logic_cant() {
    let folder = tempfile::tempdir().unwrap();
    for module_id in ["stream.jingles", "com.alice.2fast"] {
        run(folder.path(), &["new", "--page-only", module_id]).unwrap();

        let name = module_id.rsplit('.').next().unwrap();
        let said = run(&folder.path().join(name), &["validate"]).unwrap();
        assert!(said.contains(module_id), "{said}");
    }
}

/// So a change to how a window is built is made in both.
#[test]
fn both_templates_build_a_window_in_the_same_way() {
    for file in [
        ".gitignore",
        "ui/package.json",
        "ui/tsconfig.json",
        "ui/vite.config.ts",
        "ui/src/index.ts",
        "ui/src/style.css",
    ] {
        let of = |template: &str| fs::read_to_string(Path::new(template).join(file)).unwrap();

        assert_eq!(of(PAGE_TEMPLATE), of(TEMPLATE), "{file}");
    }
}

/// Words in the id can mean something in WIT, Rust or the template itself.
#[test]
fn an_id_can_have_any_word_in_it() {
    let folder = tempfile::tempdir().unwrap();
    for module_id in [
        "com.alice.stream",
        "com.alice.loop",
        "org.my-plugin.com-example",
        "com.example.my-plugin2",
    ] {
        run(folder.path(), &["new", module_id]).unwrap();

        let name = module_id.rsplit('.').next().unwrap();
        let said = run(&folder.path().join(name), &["validate"]).unwrap();
        assert!(said.contains(module_id), "{said}");
    }
}

#[test]
fn an_id_that_a_plugin_cant_have_makes_no_plugin() {
    let folder = tempfile::tempdir().unwrap();
    for (module_id, expected) in [
        (
            "jingles",
            "is not a module id such as \"com.alice.jingles\"",
        ),
        ("com.Alice.jingles", "lowercase"),
        ("../com.alice.jingles", "is not a module id"),
        ("aux.alice.jingles", "device name"),
        ("streamline.jingles", "come with Streamline"),
        ("com.alice.2fast", "\"com.alice:2fast-counter@1\""),
    ] {
        assert_refused(run(folder.path(), &["new", module_id]), &[expected]);
        assert_eq!(files_in(folder.path()), [""; 0]);
    }
}

/// The publisher is a name in the WIT file and in the Rust code of the template.
#[test]
fn a_publisher_that_is_a_word_of_wit_or_rust_makes_no_plugin() {
    let folder = tempfile::tempdir().unwrap();
    for (module_id, word) in [
        ("stream.jingles", "`stream`"),
        ("static.jingles", "`static`"),
        ("self.jingles", "`self`"),
        ("gen.jingles", "`gen`"),
        ("error.context.jingles", "`error-context`"),
    ] {
        assert_refused(run(folder.path(), &["new", module_id]), &[module_id, word]);
        assert_eq!(files_in(folder.path()), [""; 0]);
    }
}

#[test]
fn a_new_plugin_never_takes_the_place_of_something_else() {
    let folder = tempfile::tempdir().unwrap();
    write(&folder, "jingles/notes.txt", "mine");
    write(&folder, "clock", "a file");

    assert_refused(
        run(folder.path(), &["new", "com.alice.jingles"]),
        &["there is a jingles in this folder already"],
    );
    assert_refused(
        run(folder.path(), &["new", "com.alice.clock"]),
        &["there is a clock"],
    );

    assert_eq!(files_in(folder.path()), ["clock", "jingles/notes.txt"]);
}

#[test]
fn a_package_is_the_same_each_time_and_streamline_takes_it() {
    let project = clock();
    let said = run(project.path(), &["pack"]).unwrap();
    assert!(said.starts_with("Packed dist"), "{said}");
    let first = fs::read(project.path().join(CLOCK)).unwrap();

    // Other times, and another order in the folder.
    fs::remove_dir_all(project.path().join("ui")).unwrap();
    write(&project, "ui/messages/en.json", "{}");
    write(&project, "ui/index.js", "export const mount = () => {};");
    run(project.path(), &["pack"]).unwrap();

    assert_eq!(fs::read(project.path().join(CLOCK)).unwrap(), first);
    let said = run(project.path(), &["validate", CLOCK]).unwrap();
    assert!(said.contains("is fine: com.alice.clock 1.2.0"), "{said}");
}

/// The same bytes on every system. When this changes on purpose, it is a new version of the packer.
#[test]
fn a_package_says_nothing_of_the_computer_that_made_it() {
    let project = clock();
    run(project.path(), &["pack"]).unwrap();
    let package = fs::read(project.path().join(CLOCK)).unwrap();

    let name = b"logic.wasm";
    let place = package
        .windows(name.len())
        .position(|it| it == name)
        .unwrap();
    // The time and the date in the header before the name: midnight on 1 January 1980.
    assert_eq!(package[place - 20..place - 16], [0, 0, 0x21, 0]);
    let made_by = package
        .windows(4)
        .position(|it| it == b"PK\x01\x02")
        .unwrap()
        + 5;
    assert_eq!(package[made_by], 3, "it is made by Unix everywhere");
}

/// Someone else can have made the package that this checks.
#[test]
fn a_manifest_cant_do_anything_to_the_terminal() {
    let project = clock();
    let manifest = MANIFEST.replace("\"window\"", r#""\u001b]0;title\u0007\u202e""#);
    write(&project, "manifest.toml", &manifest);

    let problem = run(project.path(), &["validate"]).unwrap_err();

    let expected = r"`\u{1b}]0;title\u{7}\u{202e}`";
    assert!(problem.contains(expected), "{problem:?}");
    assert_eq!(problem.find(['\u{1b}', '\u{7}', '\u{202e}']), None);
}

#[test]
fn a_mistake_comes_with_its_file_and_line_and_makes_no_package() {
    let project = clock();
    let wrong_line = MANIFEST.replace("kind = \"window\"", "kind = \"windows\"");
    let not_there =
        format!("{MANIFEST}[[requires]]\ninterface = \"streamline:dekc@1\"\naccess = \"read\"\n");
    for (manifest, expected) in [
        (wrong_line, &["manifest.toml: line 6", "`windows`"][..]),
        (not_there, &["manifest.toml", "streamline:dekc@1"]),
        (
            MANIFEST.replace("com.alice.clock", "streamline.clock"),
            &["manifest.toml", "come with Streamline"],
        ),
    ] {
        write(&project, "manifest.toml", &manifest);
        assert_refused(run(project.path(), &["pack"]), expected);
        assert_refused(run(project.path(), &["validate"]), expected);
    }

    write(
        &project,
        "manifest.toml",
        &format!("{MANIFEST}[settingsPage]\nheight = 100\n"),
    );
    assert_refused(run(project.path(), &["pack"]), &["no ui/settings.js"]);

    let action = "[[actions]]\nid = \"play\"\nlabel = \"Play\"\ninterface = \"streamline:deck@1\"\n\
                  command = \"plya\"\n";
    write(
        &project,
        "manifest.toml",
        &format!("implements = [\"streamline:deck@1\"]\n{MANIFEST}{action}"),
    );
    assert_refused(
        run(project.path(), &["pack"]),
        &["manifest.toml", "the action play", "no command `plya`"],
    );

    let songs = "[\"com.alice:songs@1\"]";
    write(
        &project,
        "manifest.toml",
        &MANIFEST.replace("kind", &format!("implements = {songs}\nkind")),
    );
    write(
        &project,
        "interfaces/songs.wit",
        "package com-alice:songs@1.0.0;\n\ninterface {}\n",
    );
    assert_refused(
        run(project.path(), &["pack"]),
        &["interfaces/songs.wit:3:11"],
    );

    assert!(!project.path().join("dist").exists());
}

/// It could have files of the author in the package that don't belong to the plugin.
#[test]
#[cfg(unix)]
fn a_link_in_the_plugin_is_refused() {
    let project = clock();
    std::os::unix::fs::symlink("/", project.path().join("ui/everything")).unwrap();

    assert_refused(run(project.path(), &["pack"]), &["ui/everything is a link"]);
}

#[test]
fn a_file_that_is_no_package_is_refused() {
    let project = clock();
    for (file, expected) in [
        ("ui/index.js", "not a package at all"),
        ("gone.slplugin", "gone.slplugin: the package can't be read"),
    ] {
        assert_refused(run(project.path(), &["validate", file]), &[expected]);
    }
}

/// Only the app knows the folders and the texts, and the program has to give their calls too.
#[test]
fn a_plugin_that_asks_for_folders_is_fine() {
    let folder = tempfile::tempdir().unwrap();
    let mut package = ZipWriter::new(File::create(folder.path().join("a.slplugin")).unwrap());
    for (name, content) in [
        ("manifest.toml", SONG_LIST_MANIFEST.as_bytes()),
        ("logic.wasm", SONG_LIST_WASM),
    ] {
        package
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        package.write_all(content).unwrap();
    }
    package.finish().unwrap();

    let said = run(folder.path(), &["validate", "a.slplugin"]).unwrap();
    assert!(said.contains("is fine: com.example.song-list"), "{said}");
}

#[test]
fn a_command_outside_of_a_plugin_says_where_it_works() {
    let folder = tempfile::tempdir().unwrap();
    for command in ["build", "pack", "validate"] {
        assert_refused(
            run(folder.path(), &[command]),
            &["there is no manifest.toml in this folder"],
        );
    }
}

#[test]
fn a_command_that_isnt_there_shows_those_that_are() {
    let folder = tempfile::tempdir().unwrap();
    assert_refused(
        run(folder.path(), &["publish", "it"]),
        &["`publish it`", "streamline-plugin new <id>"],
    );
    assert_refused(
        run(folder.path(), &["new", "com.alice.jingles", "--page"]),
        &["`new com.alice.jingles --page`"],
    );
    assert_eq!(files_in(folder.path()), [""; 0]);
    for arguments in [&[][..], &["--help"], &["new", "--help"]] {
        let said = run(folder.path(), arguments).unwrap();
        assert!(said.contains("streamline-plugin new <id>"), "{said}");
        assert!(said.contains("--page-only"), "{said}");
    }
}

#[test]
fn a_plugin_without_the_commands_that_it_promises_is_refused() {
    let project = clock();
    let manifest = MANIFEST.replace("kind", "implements = [\"streamline:deck@1\"]\nkind");
    write(&project, "manifest.toml", &manifest);

    let expected = "logic.wasm: the module doesn't implement streamline:deck@1";
    assert_refused(run(project.path(), &["pack"]), &[expected]);
}

/// Each crate here has a panic with the place of its source file in it. The logic is that of a plugin
/// without any crate of someone else, so this only takes a second.
#[test]
fn a_package_is_the_same_from_another_folder() {
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let pack_in = |place: &str| {
        let place = folder.path().join(place);
        let files = [
            ("clock/manifest.toml", MANIFEST),
            ("clock/ui/index.js", "export const mount = () => {};"),
            (
                "clock/Cargo.toml",
                "[package]\nname = \"clock\"\nedition = \"2024\"\n[lib]\ncrate-type = [\"cdylib\"]\n\
                 [dependencies]\ntoolkit = { path = \"../toolkit\" }\n[workspace]\n",
            ),
            (
                "clock/build.rs",
                "fn main() {\n    let file = std::env::var(\"OUT_DIR\").unwrap() + \"/made.rs\";\n    \
                 std::fs::write(file, \"pub fn made(it: &[u8]) -> u8 { it[2] }\").unwrap();\n}\n",
            ),
            (
                "clock/src/lib.rs",
                "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n\
                 #[unsafe(no_mangle)]\npub fn tick(it: &[u8]) -> u8 {\n    \
                 it[0] + toolkit::second(it) + made(it)\n}\n",
            ),
            (
                "toolkit/Cargo.toml",
                "[package]\nname = \"toolkit\"\nedition = \"2024\"\n",
            ),
            (
                "toolkit/src/lib.rs",
                "pub fn second(it: &[u8]) -> u8 {\n    it[1]\n}\n",
            ),
        ];
        for (file, text) in files {
            let path = place.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let project = place.join("clock");
        run(&project, &["pack"]).unwrap();
        let logic = fs::read(project.join("target/wasm32-wasip2/release/clock.wasm")).unwrap();
        (logic, fs::read(project.join(CLOCK)).unwrap())
    };

    let (logic, package) = pack_in("here");
    let (_, other_package) = pack_in("somewhere/else");

    assert!(package == other_package, "it depends on the folder");
    let logic = String::from_utf8_lossy(&logic);
    for file in ["src", "toolkit", "made.rs"] {
        assert!(logic.contains(file), "no panic from {file}");
    }
    let name = folder.path().file_name().unwrap().to_str().unwrap();
    assert!(!logic.contains(name), "{name} is in it");
}

/// The window is in the e2e tests of the app, because that needs pnpm.
#[test]
fn the_logic_of_a_new_plugin_builds_and_streamline_takes_it() {
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    run(folder.path(), &["new", "com.alice.loop"]).unwrap();
    let project = folder.path().join("loop");
    fs::remove_dir_all(project.join("ui")).unwrap();
    fs::create_dir(project.join("ui")).unwrap();
    fs::write(
        project.join("ui/index.js"),
        "export const mount = () => {};",
    )
    .unwrap();
    // The versions that this repository has already.
    fs::copy(CARGO_LOCK, project.join("Cargo.lock")).unwrap();

    // The crates of others and the toolkit are outside of this home folder, and Cargo prefers these
    // flags to those of a config.
    let home = env::home_dir().unwrap();
    let cargo_home = env::var_os("CARGO_HOME").map_or(home.join(".cargo"), PathBuf::from);
    let rustup_home = env::var_os("RUSTUP_HOME").map_or(home.join(".rustup"), PathBuf::from);
    let variables = [
        ("CARGO_HOME", cargo_home.to_str().unwrap()),
        ("RUSTUP_HOME", rustup_home.to_str().unwrap()),
        ("HOME", folder.path().to_str().unwrap()),
        ("USERPROFILE", folder.path().to_str().unwrap()),
        ("RUSTFLAGS", "--cfg mine"),
    ];
    run_with(&project, &["pack"], &variables).unwrap();
    run(
        &project,
        &["validate", "dist/com.alice.loop-0.1.0.slplugin"],
    )
    .unwrap();

    let logic = fs::read(project.join("target/wasm32-wasip2/release/loop_logic.wasm")).unwrap();
    let logic = String::from_utf8_lossy(&logic);
    assert!(logic.contains("registry"), "a panic has no place");
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
    for folder in [home.as_path(), &cargo_home, repository.unwrap()] {
        assert!(!logic.contains(folder.to_str().unwrap()), "{folder:?}");
    }

    let code = fs::read_to_string(project.join("src/lib.rs")).unwrap();
    let mistake = code.replace("counter.count += 1;", "counter.count += one;");
    fs::write(project.join("src/lib.rs"), mistake).unwrap();
    assert_refused(
        run(&project, &["build"]),
        &["lib.rs:", "`one`", "error: the logic doesn't build"],
    );
}
