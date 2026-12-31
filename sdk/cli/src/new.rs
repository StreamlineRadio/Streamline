//! Makes the project of a new plugin.

use std::fs;
use std::io;
use std::path::Path;

use streamline_plugin_api::{InterfaceId, InvalidInterfaceId, ModuleId};

macro_rules! template {
    ($folder:literal, [$($path:literal,)*]) => {
        [$(($path, include_str!(concat!("../", $folder, "/", $path))),)*]
    };
}

/// The files of `template/`. That is a plugin in itself, so everything that checks this repository
/// checks it too. `words` in `new` are what is different in another one.
const TEMPLATE: [(&str, &str); 13] = template!(
    "template",
    [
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
    ]
);

/// The files of `template-page/`, a plugin that is only a page. It is one in itself too.
const PAGE_TEMPLATE: [(&str, &str); 10] = template!(
    "template-page",
    [
        ".gitignore",
        "README.md",
        "manifest.toml",
        "ui/package.json",
        "ui/public/messages/en.json",
        "ui/src/App.svelte",
        "ui/src/index.ts",
        "ui/src/style.css",
        "ui/tsconfig.json",
        "ui/vite.config.ts",
    ]
);

/// The words of WIT and Rust. In the template the publisher is a name on its own in both languages. The
/// name of the plugin always has something behind it there, so that can be any word.
const KEYWORDS: &str = "\
    abstract as async await become bool borrow box break char const constructor continue crate do dyn \
    else enum error-context export extern f32 f64 false final flags fn for from func future gen if impl \
    import in include interface let list loop macro map match mod move mut option override own package \
    priv pub record ref resource result return s16 s32 s64 s8 self static stream string struct super \
    trait true try tuple type typeof u16 u32 u64 u8 unsafe unsized use variant virtual where while with \
    world yield";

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

pub fn new(module_id: &str, page_only: bool) -> Result<String, String> {
    let module_id: ModuleId = module_id.parse().map_err(|err| format!("{err}"))?;
    if module_id.is_reserved() {
        return Err(format!(
            "{module_id} can't be the id of your plugin, because `streamline.` is for the plugins that \
             come with Streamline"
        ));
    }
    let maker = module_id.maker();
    let name = &module_id.as_str()[maker.len() + 1..];
    let maker_in_wit = maker.replace('.', "-");
    if !page_only {
        check_names_of_logic(&module_id, name, &maker_in_wit)?;
    }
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
        ("com-example", maker_in_wit),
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
    let template = if page_only {
        &PAGE_TEMPLATE[..]
    } else {
        &TEMPLATE[..]
    };
    for (file, text) in template {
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

/// The template with logic has an interface with the id in its name, in WIT and in Rust.
fn check_names_of_logic(
    module_id: &ModuleId,
    name: &str,
    maker_in_wit: &str,
) -> Result<(), String> {
    format!("{}:{name}-counter@1", module_id.maker())
        .parse::<InterfaceId>()
        .map_err(|err: InvalidInterfaceId| {
            format!(
                "no new plugin can be made for {module_id}, because of the interface in it: {err}"
            )
        })?;
    if KEYWORDS.split(' ').any(|word| word == maker_in_wit) {
        return Err(format!(
            "no new plugin can be made for {module_id}, because `{maker_in_wit}` is a word of Rust or WIT, \
             the languages of its logic. Put something in front, such as com.{module_id}"
        ));
    }
    Ok(())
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
