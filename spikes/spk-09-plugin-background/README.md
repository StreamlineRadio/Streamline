# SPK-09: background work of a plugin

Throwaway spike for #950. It runs the background work of one plugin in two ways: on a real thread in the plugin, and in a second copy of the plugin with its own memory. The results and the decision are in [ADR 0011](../../docs/adr/0011-plugin-background-work.md).

## What's here

| Path                  | What it is                                                                                                                             |
| --------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `wit/plugin.wit`      | What the app asks of the plugin, and what the second copy needs on top of that                                                         |
| `guest/`              | The plugin. `src/lib.rs` is the same for both ways. `src/copy.rs` and `src/threads.rs` each have a `background::start`                 |
| `guest/src/large.rs`  | Decoders, patterns and a scripting language, for the large plugin                                                                      |
| `host/src/runtime.rs` | The setup of `crates/plugin-host/src/runtime.rs`, with the memory limit that the copies share                                          |
| `host/src/copy.rs`    | A plugin with copies                                                                                                                   |
| `host/src/threads.rs` | A plugin with threads. `Loop::Now` calls it as the app does now, `Loop::Concurrent` runs the event loop of its store all the time      |
| `host/src/points.rs`  | The three points: commands while the work waits or computes, and a stop                                                                |
| `host/src/ends.rs`    | Second copy only: an end, an error, a crash, a 9th piece of work, the shared memory, turning the plugin off, a quit, and other plugins |
| `host/src/measure.rs` | One run of the measurements                                                                                                            |
| `measure.sh`          | Builds everything, runs it, and writes `results/`                                                                                      |
| `results/`            | What the last run gave, with the load of the computer in `load.txt`                                                                    |

## Run it

Needs rustup and Linux. `rust-toolchain.toml` pins Rust 1.100.0 with the WASI targets.

Threads also need the libc of [wasi-sdk 35](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-35), because the one in Rust has none:

```bash
WASI_SDK_PATH=/path/to/wasi-sdk-35.0 ./measure.sh
```

It takes about 10 minutes, and the measurements want a computer that does nothing else. `RUNS=2` makes it shorter.

To see only the three points, after that:

```bash
target/release/host points copy target/plugins/small-copy.wasm
target/threads/release/host points threads target/plugins/small-threads.wasm
```
