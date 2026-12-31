//! Makes the `.slplugin` file: a zip that is the same, byte for byte, when what goes in it is.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use streamline_plugin_host::Package;
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, System, ZipWriter};

use crate::build::build;
use crate::check::{check, read_manifest};

/// A component with nothing in it, for a plugin that does everything in its web UI.
const NO_LOGIC: &[u8] = b"\0asm\x0d\0\x01\0";

/// The files by their name in the package.
type Files = BTreeMap<String, Vec<u8>>;

pub fn pack(project: &Path) -> Result<String, String> {
    // A mistake in the manifest shows at once, and not after the build.
    let manifest = read_manifest(project)?;
    let built = build(project)?;
    let mut files = Files::from([
        (
            "manifest.toml".to_owned(),
            read(&project.join("manifest.toml"))?,
        ),
        (
            "logic.wasm".to_owned(),
            built.logic.map_or(Ok(NO_LOGIC.to_vec()), |it| read(&it))?,
        ),
    ]);
    if let Some(ui) = built.ui {
        add_folder(&mut files, &ui, "ui")?;
    }
    let interfaces = project.join("interfaces");
    if interfaces.exists() {
        add_folder(&mut files, &interfaces, "interfaces")?;
    }

    let bytes = zip(&files).map_err(|err| format!("can't make the package: {err}"))?;
    let package = Package::from_bytes(bytes.clone()).map_err(|err| err.to_string())?;
    check(&package)?;
    let folder = project.join("dist");
    let path = folder.join(format!("{}-{}.slplugin", manifest.id, manifest.version));
    fs::create_dir_all(&folder)
        .and_then(|()| fs::write(&path, &bytes))
        .map_err(|err| format!("can't write {}: {err}", path.display()))?;
    Ok(format!(
        "Packed {} ({} KB).\n",
        path.display(),
        bytes.len().div_ceil(1000)
    ))
}

fn add_folder(files: &mut Files, folder: &Path, name: &str) -> Result<(), String> {
    let unreadable = |err| format!("can't read {}: {err}", folder.display());
    for entry in fs::read_dir(folder).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(unreadable)?;
        let entry_name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("{} has a name that is no text", path.display()))?;
        let name = format!("{name}/{entry_name}");
        if file_type.is_dir() {
            add_folder(files, &path, &name)?;
        } else if file_type.is_file() {
            files.insert(name, read(&path)?);
        } else {
            return Err(format!(
                "{} is a link or a device, and a package may only have files and folders",
                path.display()
            ));
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|err| format!("can't read {}: {err}", path.display()))
}

/// Nothing in it says when, where or on which system it was made.
fn zip(files: &Files) -> Result<Vec<u8>, ZipError> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default())
        .system(System::Unix)
        .unix_permissions(0o644);
    let mut package = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in files {
        package.start_file(name, options)?;
        package.write_all(content)?;
    }
    Ok(package.finish()?.into_inner())
}
