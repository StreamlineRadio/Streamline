//! What the process does that compiles, and what it and the app say to each other.

use std::io::{self, Read, Write};
use std::process;
use std::thread;

use streamline_core::pool::background_thread_count;
use streamline_core::priority::lower_to_lowest;
use wasmtime::OutOfMemory;

use super::{MAX_CODE_BYTES, TOO_MUCH_MEMORY, system};
use crate::compile_cost;
use crate::logic::{LoadError, MAX_LOGIC_BYTES};
use crate::one_line::one_line;
use crate::runtime::engine;

/// This many compile 1 MB of code in 0.4 seconds, and most modules are far smaller. Each works on
/// a function of its own, so with more of them a greedy module could also take more memory.
pub(crate) const MAX_THREADS: usize = 4;

/// Comes before the answer. A library can print something of its own before that, and so does the
/// program that runs the tests.
const MARK: &[u8] = b"streamline-code:";

// What comes right after the mark, and says what the rest is.
const CODE: u8 = 0;
const NOT_COMPILED: u8 = 1;
const TOO_COMPLEX: u8 = 2;

/// More than an answer with what else is printed can be.
pub(super) const MAX_ANSWER_BYTES: u64 = MAX_CODE_BYTES as u64 + (1 << 20);

const HEADER_BYTES: usize = 16;

/// What goes before the component.
pub(super) fn request_header(memory_bytes: u64, wasm: &[u8]) -> [u8; HEADER_BYTES] {
    let mut header = [0; HEADER_BYTES];
    header[..8].copy_from_slice(&memory_bytes.to_le_bytes());
    header[8..].copy_from_slice(&(wasm.len() as u64).to_le_bytes());
    header
}

pub(super) fn run() -> ! {
    let status = match answer_the_app() {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    };
    process::exit(status)
}

fn answer_the_app() -> io::Result<()> {
    lower_to_lowest("module-compiler");
    let mut app = io::stdin();
    let mut header = [0; HEADER_BYTES];
    app.read_exact(&mut header)?;
    let [memory_bytes, wasm_bytes] =
        [&header[..8], &header[8..]].map(|bytes| u64::from_le_bytes(bytes.try_into().unwrap()));
    system::limit_this_process(memory_bytes)?;
    let mut wasm = vec![0; (wasm_bytes as usize).min(MAX_LOGIC_BYTES)];
    app.read_exact(&mut wasm)?;
    thread::Builder::new()
        .name("app-is-gone".to_owned())
        .spawn(move || {
            // The app sends nothing more, so this only comes back at the end of it.
            let _ = app.read(&mut [0]);
            process::exit(1);
        })?;
    let threads = rayon::ThreadPoolBuilder::new()
        .num_threads(thread_count())
        .thread_name(|index| format!("module-compiler-{index}"))
        .start_handler(|index| lower_to_lowest(&format!("module-compiler-{index}")))
        .build()
        .map_err(io::Error::other)?;
    let (kind, answer) = match threads.install(|| compile(&wasm)) {
        Ok(code) => (CODE, code),
        Err(LoadError::TooComplex(problem)) => (TOO_COMPLEX, problem.into_owned().into()),
        Err(LoadError::Compile(problem)) => (NOT_COMPILED, problem.into()),
        Err(other) => return Err(io::Error::other(other)),
    };
    let mut app = io::stdout().lock();
    app.write_all(MARK)?;
    app.write_all(&[kind])?;
    app.write_all(&answer)?;
    app.flush()
}

pub(super) fn thread_count() -> usize {
    background_thread_count().min(MAX_THREADS)
}

fn compile(wasm: &[u8]) -> Result<Vec<u8>, LoadError> {
    compile_cost::check(wasm)?;
    let code = engine().precompile_component(wasm).map_err(|err| {
        if err.is::<OutOfMemory>() {
            TOO_MUCH_MEMORY
        } else {
            LoadError::Compile(one_line(format_args!("{err:#}")))
        }
    })?;
    if code.len() > MAX_CODE_BYTES {
        return Err(LoadError::TooComplex("it becomes too much code".into()));
    }
    Ok(code)
}

/// `None` when there is no answer in what the process printed.
pub(super) fn read_answer(mut printed: Vec<u8>) -> Option<Result<Vec<u8>, LoadError>> {
    let mark = printed.windows(MARK.len()).position(|part| part == MARK)?;
    let kind = *printed.get(mark + MARK.len())?;
    printed.drain(..=mark + MARK.len());
    let problem = |printed: Vec<u8>| one_line(String::from_utf8_lossy(&printed));
    match kind {
        CODE => Some(Ok(printed)),
        NOT_COMPILED => Some(Err(LoadError::Compile(problem(printed)))),
        TOO_COMPLEX => Some(Err(LoadError::TooComplex(problem(printed).into()))),
        _ => None,
    }
}
