//! The host of the spike, see README.md.

mod copy;
mod ends;
mod measure;
mod points;
mod runtime;
mod stats;
mod thread_time;
#[cfg(feature = "threads")]
mod threads;

use points::Way;
use wasmtime::component::Component;

fn engine_of(way: Way, file: &str) -> wasmtime::Result<Component> {
    Component::from_file(&runtime::engine(way != Way::Copy), file)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> wasmtime::Result<()> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let [what, way_name, file, ref more @ ..] = arguments[..] else {
        panic!("host <what> <way> <file>");
    };
    let way = match way_name {
        "copy" => Way::Copy,
        #[cfg(feature = "threads")]
        "threads-now" => Way::ThreadsNow,
        #[cfg(feature = "threads")]
        "threads" => Way::Threads,
        other => panic!("this build has no {other}"),
    };
    match what {
        "spawn" => points::spawn(way, file).await,
        "points" => points::points(way, file).await,
        "ends" => ends::ends(way, file).await,
        "compile" => measure::compile(way, file, more[0]),
        "once" => measure::once(way, way_name, file, more[0], more[1] == "cold").await,
        "calls" => measure::calls(way, file).await,
        other => panic!("there is no {other}"),
    }
}
