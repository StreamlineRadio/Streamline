//! What Streamline does when it loads a package, up to the start of the plugin. All of it is the code
//! of the app itself, so a package that is fine here loads there too.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use streamline_core::store::Store;
use streamline_plugin_api::{Manifest, interfaces};
use streamline_plugin_host::{CompileProgram, Limits, ModuleRuntime, Modules, Package};

pub fn check_manifest(project: &Path) -> Result<String, String> {
    let manifest = read_manifest(project)?;
    Ok(format!("manifest.toml of {} is fine.\n", manifest.id))
}

pub fn read_manifest(project: &Path) -> Result<Manifest, String> {
    let text = fs::read(project.join("manifest.toml")).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => {
            "there is no manifest.toml in this folder. Go to the folder of your plugin first"
                .to_owned()
        }
        _ => format!("can't read manifest.toml: {err}"),
    })?;
    let text = String::from_utf8(text).map_err(|_| "manifest.toml is not UTF-8 text".to_owned())?;
    let manifest = Manifest::parse(&text).map_err(|err| format!("manifest.toml: {err}"))?;
    check_names(&manifest)?;
    Ok(manifest)
}

pub fn check_file(file: &Path) -> Result<String, String> {
    let name = file.display();
    let checked = Package::read(file)
        .map_err(|err| err.to_string())
        .and_then(|package| check(&package).map(|()| package));
    let package = checked.map_err(|problem| format!("{name}: {problem}"))?;
    let manifest = package.manifest();
    Ok(format!(
        "{name} is fine: {} {}.\n",
        manifest.id, manifest.version
    ))
}

/// Whether Streamline can start the plugin of this package.
pub fn check(package: &Package) -> Result<(), String> {
    let manifest = package.manifest();
    check_names(manifest)?;
    let logic = package.logic().map_err(|err| err.to_string())?;
    let compiler = CompileProgram::this_app()
        .map_err(|err| format!("can't start the compiler of Streamline: {err}"))?;
    let runtime = ModuleRuntime::start(Limits::default(), compiler, None);
    let modules = Arc::new(Modules::new(Arc::new(Store::new(0)), interfaces::all()));
    let load = modules.load(
        &runtime,
        manifest,
        package.descriptions(),
        logic,
        // The app has nothing else for the logic of a plugin either.
        |_| Ok(()),
    );
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime without I/O starts")
        .block_on(load)
        .map(|_| ())
        .map_err(|err| format!("logic.wasm: {err}"))
}

/// What the manifest can't know by itself: whether Streamline has what it names.
fn check_names(manifest: &Manifest) -> Result<(), String> {
    if manifest.id.is_reserved() {
        return Err(format!(
            "manifest.toml: {} can't be the id of your plugin, because `streamline.` is for the plugins \
             that come with Streamline",
            manifest.id
        ));
    }
    let known = interfaces::all().map(|(interface, _)| interface);
    let mut required = manifest.requires.iter().map(|it| &it.interface);
    match required.find(|it| it.is_of_the_app() && !known.contains(it)) {
        Some(interface) => Err(format!(
            "manifest.toml: it requires {interface}, and this version of Streamline doesn't have that"
        )),
        None => Ok(()),
    }
}
