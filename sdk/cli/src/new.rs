//! Makes the project of a new plugin.

use std::fs;
use std::io;
use std::path::Path;

use streamline_plugin_api::{InterfaceId, InvalidInterfaceId, ModuleId};

macro_rules! template {
    ($($path:literal,)*) => {
        [$(($path, include_str!(concat!("../template/", $path))),)*]
    };
}

/// The files of `template/`. That is a plugin in itself, so everything that checks this repository
/// checks it too. `words` in `new` are what is different in another one.
const TEMPLATE: [(&str, &str); 13] = template![
    ".gitignore",
    "Cargo.toml",
    "README.md",
    "interfaces/counter.wit",
    "manifest.toml",
    "src/lib.rs",
    "ui/package.json",
    "ui/public/messages/en.json",
    "ui/src/App.svelte",
    "ui/src/index.ts",
    "ui/src/style.css",
    "ui/tsconfig.json",
    "ui/vite.config.ts",
];

/// Where the end of `Cargo.toml` begins that the template needs in the workspace of Streamline.
const IN_THE_WORKSPACE: &str = "\n# Only for the workspace of Streamline.";

/// The end of `Cargo.toml` in its place, for a plugin on its own.
const ON_ITS_OWN: &str = r#"
[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
strip = true

# The plugin is on its own, also when a folder above it is a workspace of Cargo.
[workspace]
"#;

pub fn new(module_id: &str) -> Result<String, String> {
    let module_id: ModuleId = module_id.parse().map_err(|err| format!("{err}"))?;
    if module_id.is_reserved() {
        return Err(format!(
            "{module_id} can't be the id of your plugin, because `streamline.` is for the plugins that \
             come with Streamline"
        ));
    }
    let maker = module_id.maker();
    let name = &module_id.as_str()[maker.len() + 1..];
    let interface = format!("{maker}:{name}-counter@1");
    interface
        .parse::<InterfaceId>()
        .map_err(|err: InvalidInterfaceId| {
            format!(
                "no new plugin can be made for {module_id}, because of the interface in it: {err}"
            )
        })?;
    // Nothing is on crates.io or npm yet, so a plugin uses what this program was built next to.
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("it is in sdk/");
    if !sdk.join("rust").exists() || !sdk.join("js/components").exists() {
        return Err(format!(
            "the toolkits for plugins are no longer in {}. Install this program again, from where your \
             copy of Streamline is now",
            sdk.display()
        ));
    }
    let sdk = sdk.display().to_string().replace('\\', "/");
    let words = [
        ("com.example", maker.to_owned()),
        ("com-example", maker.replace('.', "-")),
        ("com_example", maker.replace(['.', '-'], "_")),
        ("my-plugin", name.to_owned()),
        ("my_plugin", name.replace('-', "_")),
        ("My plugin", title(name)),
        ("Example", title(maker.rsplit('.').next().unwrap_or(maker))),
        ("../../rust", format!("{sdk}/rust")),
        ("workspace:*", format!("link:{sdk}/js/components")),
    ];

    let folder = Path::new(name);
    fs::create_dir(folder).map_err(|err| match err.kind() {
        io::ErrorKind::AlreadyExists => format!(
            "there is a {name} in this folder already. Nothing in it was changed. Move it, or make the \
             plugin in another folder"
        ),
        _ => format!("can't make the folder {name}: {err}"),
    })?;
    for (file, text) in TEMPLATE {
        let mut text = fill_in(text, &words);
        if let Some(end) = text.find(IN_THE_WORKSPACE) {
            text.replace_range(end.., ON_ITS_OWN);
        }
        let path = folder.join(file);
        fs::create_dir_all(path.parent().expect("it is in the folder"))
            .and_then(|()| fs::write(&path, text))
            .map_err(|err| format!("can't write {}: {err}", path.display()))?;
    }
    Ok(format!(
        "Made a plugin in {name}/. To pack it:\n\n  cd {name}\n  streamline-plugin pack\n"
    ))
}

/// `jingle-box` is "Jingle box".
fn title(name: &str) -> String {
    let words = name.replace('-', " ");
    let (first, rest) = words.split_at(1);
    first.to_uppercase() + rest
}

/// Puts the second text of each pair in the place of the first one. What was put in stays as it is,
/// also when it looks like one of the others.
fn fill_in(text: &str, words: &[(&str, String)]) -> String {
    let mut filled = String::new();
    let mut rest = text;
    while let Some((start, word, value)) = words
        .iter()
        .filter_map(|(word, value)| Some((rest.find(word)?, word, value)))
        .min_by_key(|(start, ..)| *start)
    {
        filled += &rest[..start];
        filled += value;
        rest = &rest[start + word.len()..];
    }
    filled + rest
}
