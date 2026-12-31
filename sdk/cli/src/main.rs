//! `streamline-plugin`: makes a new plugin, builds it, packs it and checks the package.

mod build;
mod check;
mod new;
mod pack;

use std::env;
use std::path::Path;
use std::process::ExitCode;

use streamline_plugin_host::compile_if_asked;

const USAGE: &str = "\
streamline-plugin makes plugins for Streamline.

  streamline-plugin new <id>              makes a plugin with a window in a new folder,
                                          such as `streamline-plugin new com.alice.jingles`
  streamline-plugin new <id> --page-only  makes one that is only a page, without logic
  streamline-plugin build                 builds the logic and the web UI
  streamline-plugin pack                  builds them and makes the .slplugin file in dist/
  streamline-plugin validate              checks manifest.toml
  streamline-plugin validate <file>       checks a .slplugin file, as Streamline does when it
                                          loads it

All but `new` work in the folder that you are in, which has the manifest.toml of the plugin.
";

fn main() -> ExitCode {
    // `check` starts this program once more to compile the logic, as Streamline does with itself.
    compile_if_asked();
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let words: Vec<_> = arguments.iter().map(|it| it.to_string_lossy()).collect();
    let words: Vec<_> = words.iter().map(|word| &**word).collect();
    let here = Path::new("");
    let done = match words[..] {
        [] | ["help" | "--help" | "-h", ..] | [_, "--help" | "-h"] => Ok(USAGE.to_owned()),
        ["new", "--page-only", module_id] | ["new", module_id, "--page-only"] => {
            new::new(module_id, true)
        }
        ["new", module_id] => new::new(module_id, false),
        ["build"] => check::read_manifest(here)
            .and_then(|_| build::build(here))
            .map(|_| String::new()),
        ["pack"] => pack::pack(here),
        ["validate"] => check::check_manifest(here),
        ["validate", _] => check::check_file(Path::new(&arguments[1])),
        _ => Err(format!(
            "`{}` is not a command of this program.\n\n{USAGE}",
            words.join(" ")
        )),
    };
    match done {
        Ok(message) => {
            print!("{}", visible(&message));
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("error: {}", visible(problem.trim_end()));
            ExitCode::FAILURE
        }
    }
}

/// Writes out what does something to the terminal instead of showing there. The text can come from a
/// package of someone else.
fn visible(text: &str) -> String {
    let mut shown = String::new();
    for char in text.chars() {
        match char {
            '\n' | '"' | '\'' | '\\' => shown.push(char),
            _ => shown.extend(char.escape_debug()),
        }
    }
    shown
}
