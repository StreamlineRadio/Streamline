# ADR 0011: what background work of a plugin runs on (SPK-09)

- Status: accepted
- Date: 2027-01-01
- Issue: #950 (SPK-09)
- Spike: [`spikes/spk-09-plugin-background`](../../spikes/spk-09-plugin-background)
- Feeds: #274 (more threads for plugins) and #952 (background work)
- Builds on: ADR 0002

## Context

A plugin does one thing at a time. While it plays a stream in a command, it can't hear "Stop". So plugins get background work, which runs next to the plugin:

```rust
self.playing = Some(background::start(play, url)); // dropping it stops the work
```

The maker of a plugin writes this either way. Under it can be a real thread, or a second copy of the plugin with its own memory. Real threads only win when all three hold:

1. They work with the normal Rust tools.
2. Commands still arrive while a thread waits.
3. A thread can be stopped while it waits.

## Decision

Background work runs in a second copy of the plugin. Real threads fail the first and the third point, and the second only holds in part.

|                                     | Real thread                                              | Second copy                        |
| ----------------------------------- | -------------------------------------------------------- | ---------------------------------- |
| 1. Works with the normal Rust tools | No. `std::thread` gives an error in every Rust until now | Yes, Rust 1.100 as the repo has it |
| 2. Commands arrive while it waits   | Yes for a server and `sleep`, no for a call to the app   | Yes                                |
| Commands arrive while it computes   | No                                                       | Yes                                |
| 3. Can be stopped while it waits    | No                                                       | Yes, in 0.2 to 0.3 ms              |

The third point won't change with a new version of Rust alone, see [When to look at this again](#when-to-look-at-this-again).

## What I built

`spikes/spk-09-plugin-background` has one plugin that is built both ways, and a host with the setup of `crates/plugin-host/src/runtime.rs`: one thread for all plugins on tokio, a store and a mailbox of 64 calls for each instance, an epoch tick of 10 ms at which a plugin that computes gives the thread back, and 128 MiB of memory. The background work of the plugin waits for a server that never sends anything, sleeps, calls a function of the app that never answers, computes without an end, or computes 5 ms in every 100 as a decoder would. Meanwhile the host sends 200 commands, and then it stops the work.

Versions: Rust 1.100.0, wasmtime and wasmtime-wasi 52.0.1, and wit-bindgen 0.64.1, which are those of the repo. Also Rust 1.103.0-nightly of 2026-12-31 and wasi-sdk 35. The plugin is built as `dev/test-module/build.rs` does it.

## Real threads

### 1. The normal Rust tools

- On `wasm32-wasip2`, the target of our plugins, `std::thread` gives "Not supported (os error 58)".
- `wasm32-wasip3` is new in Rust 1.100, and gives the same error. [Its page in the Rust docs](https://doc.rust-lang.org/1.100.0/rustc/platform-support/wasm32-wasip3.html) says that threads are coming, "before the end of the year". They aren't there yet: the newest stable Rust is 1.101.0 and its page says the same, and the nightly of 2026-12-31 still gives the error.
- It works when the libc in Rust is replaced by the one of [wasi-sdk 35](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-35) of 2026-12-11, the first that has threads on by default. That takes a download of 195 MB and three options for the linker (`measure.sh`). So that is what I tested the other points with. It is no normal tool for the maker of a plugin.
- `wasm32-wasip1-threads` has had threads for longer, and they run on several cores. But it makes a module and not a component: wit-component stops at `wasi::thread-spawn`. Our plugins are components. wasmtime also lists [wasi-threads](https://docs.wasmtime.dev/stability-tiers.html) as unsupported.

### 2. Commands while it waits

These threads take turns on one thread of the app. They only switch when one of them waits ([component model, "Summary"](https://github.com/WebAssembly/component-model/blob/main/design/mvp/Concurrency.md#summary): "switching between threads only at explicit program points").

| The work                                        | Commands, with a thread | Commands, with a second copy |
| ----------------------------------------------- | ----------------------- | ---------------------------- |
| waits for a server                              | 0.19 ms (0.6)           | 0.14 ms (0.6)                |
| sleeps                                          | 0.27 ms (0.6)           | 0.13 ms (0.6)                |
| calls a function of the app that doesn't answer | None arrives            | 0.13 ms (0.5)                |
| the same, as `async func` in WIT                | 0.16 ms (0.3)           | Not needed                   |
| computes 5 ms in every 100                      | 0.16 ms (14.5)          | 0.13 ms (2.7)                |
| computes without an end, at most half a core    | None arrives            | 1.6 ms (8.8)                 |
| computes without an end or a limit              | None arrives            | 4.0 ms (6.0)                 |

This is from the command in the mailbox to its answer, the median of 200 commands with the worst in brackets. "None" is no answer in 2 seconds.

- A thread that computes isn't interrupted for a command. The tick of 10 ms lets other plugins go on, but not the other threads of the same plugin. A decoder that reads far ahead would hold up "Stop" for as long as that takes.
- Slowing a plugin down to half a core (#274) slows its commands down with it, because the limit is on the whole store.
- All functions of the app that can wait (`http` of #988, the commands of other modules) would have to become `async func` in `host.wit`, and be written again for wasmtime's `func_wrap_concurrent`.
- The threads only run while the app runs the event loop of the store (`Store::run_concurrent`). The app calls a plugin and then leaves the store alone. In that setup commands did arrive, but the work stood still between them: it did 1 round of 100 ms in the first second, and 9 with the event loop.

### 3. Stopping it

Nothing stops a thread. After "stop" the thread and its connection were still there 2 seconds later, whether it slept or waited for the server.

- Rust has no function for it.
- libc has `pthread_cancel`, and it gives error 58, not supported. Its header says "WASI has no cancellation support".
- The component model leaves it out on purpose ([Cancellation](https://github.com/WebAssembly/component-model/blob/main/design/mvp/Concurrency.md#cancellation)): "The Component Model does not provide a mechanism to force prompt termination of threads as this can lead to leaks and corrupt state in a still-live component instance."
- wasmtime says the same about the host ([`Func::call_concurrent`](https://docs.rs/wasmtime/52.0.1/wasmtime/component/struct.Func.html#method.call_concurrent)): "Hard-cancelling a task will only ever be possible by dropping the entire store". That is the whole plugin, with everything that it has in memory.

### What else it would cost

- Code for `wasm32-wasip3` only uses WASI 0.3. How we open files, follow links and count connections (#957) is written for WASI 0.2, and would have to be done again. wasmtime-wasi calls its 0.3 "experimental, unstable and incomplete" and "not ready for production use" ([source](https://docs.rs/wasmtime-wasi/52.0.1/wasmtime_wasi/p3/index.html)), and wasmtime calls its support for threads "_very_ incomplete" ([`Config::wasm_component_model_threading`](https://docs.rs/wasmtime/52.0.1/wasmtime/struct.Config.html#method.wasm_component_model_threading)).
- Every command to every plugin gets slower, also without background work: 0.09 µs now, 0.84 µs when wasmtime is built with what threads need, and 0.85 µs for a plugin that is built with threads.
- The program of the spike is 2.9 MB larger.

## The second copy

The host makes another store from the same compiled code, in a task of its own. It calls one function in it, and drops it when that function returns. Nothing is compiled or loaded for it.

### How the function and the value go over

A function in WASM is a number: its place in the table of functions. The copy is made from the same code, so the number means the same there. `background::start` gives the app two numbers and the value as JSON. One number is the function of the plugin. The other is a small function of the toolkit that knows the types, reads the value and calls the first.

- The value has to be `Serialize` and `DeserializeOwned`, as the state of a module is now. It is a copy: a change in the work isn't seen in the plugin.
- What can't be copied doesn't compile: an open file or connection as the value, and a closure that uses something around it. The work opens its own file or connection.
- The numbers come from the plugin itself. WASM checks that there is a function of that type, so a wrong one does nothing outside the copy. The toolkit needs two lines of `unsafe` to make a function of a number.
- A value of 1 MiB makes the start take 3 to 4 ms (the worst was 5.6). It counts for the 16 MiB that a plugin may hand to the app in one call.

### What the copies share

| Shared with the plugin                                                                       | Its own                                             |
| -------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| The compiled code                                                                            | Its memory: variables, statics and `thread_local`   |
| The 128 MiB of memory                                                                        | Its open files and connections, which close with it |
| The id of the instance, so its state, its commands and its log lines are those of the plugin | The time that it computes, and its turns            |
| The settings, which it reads as they are at that moment                                      | One call at a time, apart from the plugin           |
| The folders and files on the disk                                                            |                                                     |
| The limits on open files and connections, on the log and on the state that it shows          |                                                     |

I built the shared memory limit with a counter that all stores of an instance use (`SharedMemory` in `host/src/runtime.rs`). wasmtime's own `StoreLimits` only knows one store.

### How it ends

| What happens                                        | The copies                                                                                                                                      |
| --------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| The plugin drops the value                          | Gone in 0.2 to 0.3 ms, with the connection closed. In 4 to 8 ms when it computes: at the next tick                                              |
| The function returns, or gives an error             | The plugin hears it                                                                                                                             |
| The work crashes, or has no memory left             | Only the copy is broken. The app then stops the whole plugin with "Load again", as decided for #952                                             |
| The plugin crashes, is turned off or gets an update | They go with it, because the store of the plugin has their handles. I tried it with turning off: 8 that waited for a server were gone in 0.2 ms |
| The app quits                                       | The same, with 8 of them in 0.2 ms                                                                                                              |

A call for a file that hangs in the system is left behind, as it is for a plugin itself since #957.

### How many

8 for each instance, as decided. A 9th gets an error at once. The place has to be free as soon as the plugin drops the value, and not when the copy is gone. Otherwise a plugin with 8 can't drop one and start the next in the same command.

On the one thread that all plugins have now, they take turns. 200 commands to another plugin meanwhile:

| Background work                  | Commands to another plugin |
| -------------------------------- | -------------------------- |
| None                             | 0.3 ms (0.6)               |
| 1 that computes, half a core     | 3.1 ms (9.7)               |
| 8 that compute, half a core each | 2.0 ms (10.1)              |
| 8 that compute without a limit   | 2.0 ms (10.2)              |

Half a core is a wait of 10 ms after every 10 ms of computing, with `UpdateDeadline::YieldCustom` of wasmtime. One copy then used 0.47 of a core. More than one core for all plugins together has to come from #274.

## Measurements

On a desktop with Linux and a processor with 28 threads. Each run is a process of its own, and there are 25 of each. The numbers are the median, and the worst in brackets. The load of the computer was 3.2 to 3.7, and part of that is the measuring itself.

The small plugin is 0.2 MB. The large one is 3.9 MB (4.5 MB with threads), and has the decoders of Symphonia, regex and the scripting language Rhai. Its work uses all three once.

### Time

In milliseconds:

|                                  | Small, copy | Small, thread | Large, copy | Large, thread |
| -------------------------------- | ----------- | ------------- | ----------- | ------------- |
| Load, nothing in the cache       | 55 (61)     | 67 (72)       | 718 (853)   | 749 (802)     |
| Load from the cache              | 1.0 (1.1)   | 1.2 (1.3)     | 9.7 (11.6)  | 9.1 (12.0)    |
| Start of the plugin itself, cold | 0.29 (0.48) | 0.31 (0.36)   | 0.50 (1.28) | 0.73 (1.07)   |
| The same, from the cache         | 0.27 (0.44) | 0.31 (0.37)   | 0.50 (1.02) | 0.72 (1.23)   |
| First start of work, cold        | 0.14 (0.34) | 0.07 (0.18)   | 0.15 (0.29) | 0.10 (0.22)   |
| The same, from the cache         | 0.13 (0.26) | 0.10 (0.18)   | 0.17 (0.32) | 0.13 (0.24)   |
| A later start of work, cold      | 0.25 (0.43) | 0.18 (0.32)   | 0.27 (0.41) | 0.21 (0.33)   |
| The same, from the cache         | 0.25 (0.39) | 0.16 (0.39)   | 0.25 (0.38) | 0.19 (0.38)   |

- "Cold" compiles the plugin first, in a process of its own on 4 threads, but without the low priority that it has in the app. "From the cache" reads the machine code from a file.
- The start of the work is from the command in the mailbox to the first line of the function. The cache makes no difference for it, because the code is in memory by then. A later start is the median of 7 in a run.

### Memory

|                                     | Small, copy   | Small, thread | Large, copy     | Large, thread   |
| ----------------------------------- | ------------- | ------------- | --------------- | --------------- |
| In use: the program with the plugin | 7.8 MiB       | 10.0 MiB      | 17.7 MiB        | 20.5 MiB        |
| In use: 1 piece of work more        | 188 KiB (304) | 436 KiB (500) | 968 KiB (1148)  | 1300 KiB (1356) |
| In use: 8 pieces of work more       | 536 KiB (652) | 584 KiB (648) | 3072 KiB (3252) | 2284 KiB (2340) |
| Counted: the plugin                 | 1.1 MiB       | 1.1 MiB       | 2.3 MiB         | 2.3 MiB         |
| Counted: 1 piece of work more       | 1.1 MiB       | 2.0 MiB       | 2.4 MiB         | 2.2 MiB         |
| Counted: 8 pieces of work more      | 8.5 MiB       | 16.0 MiB      | 19.5 MiB        | 16.2 MiB        |

These are from the cache. Without it they were the same, within 60 KiB.

- "In use" is what only this process has in memory, as Linux counts it. wasmtime shares the pages that a copy doesn't change.
- "Counted" is what goes off the 128 MiB. A copy starts with the stack of 1 MiB and the data of the plugin, and has to fill its own memory from there. A thread takes 2 MiB, the default stack of Rust.
- So 8 copies take 9 to 20 MiB of the limit, and the rest is for what they do.

### Not measured

- Windows and macOS: nothing was run there. There a copy takes more memory in use, up to what is counted. wasmtime [shares unchanged pages](https://docs.rs/wasmtime/52.0.1/wasmtime/struct.Config.html#method.memory_init_cow) on Linux. On Windows it always copies, and on macOS it only shares when it loads the code straight from a file, which the app doesn't do (ADR 0006).
- The memory of a real player. It has its buffers and the tables of a decoder on top of this.
- The time of the start in the app itself. The copy of the spike has fewer host functions.
- A start while the computer is busy. In one trial run of each, with other builds and a load of 42, the first start of a copy took 0.2 to 1.6 ms.

## For #952

- **The start of a module runs in the copy too.** `ask_for_the_start` (`sdk/rust/src/module.rs`) sets the current folder, which the work needs. It also subscribes, and the copy must not get messages for that. `Module::start` must not run in the copy. `Running::with` would do that by itself when the work calls `Radio::with(...)`, and give it a second, empty `Radio`. That has to be a clear error.
- **Waiting for other modules.** `Waits` (`crates/plugin-host/src/commands.rs`) keeps one wait for each instance. A copy and its plugin can wait at the same time, so a copy needs a number of its own there. For state it keeps the number of the plugin.
- **Playing while it plays.** In `self.playing = Some(background::start(play, url))` Rust starts the new work before it drops the old one. For a moment there are two.
- **The memory is full at the start.** In the spike that stops the plugin. I suggest the same as for a 9th piece of work: it doesn't start, and `background_ended` says why.

- **10 seconds without asking the app anything.** `ThreadTime` counts a whole call, and for background work that is all of its time. So the count has to start again each time that the work calls the app. wasmtime has `Store::call_hook` for that, which I didn't try.

Three things that the ticket doesn't say, with what I would do:

- Half a core for each piece of work, or for an instance with all its work together? I would take each piece. Otherwise one that computes a lot makes the sound of another stutter.
- `background::send` while the plugin is busy and its queue is full. I would let the work wait for room. It can still be stopped then, and nothing gets lost.
- `timers` and `state::subscribe` in the work. Their answers come in functions of the plugin, which the copy doesn't run. I would give a clear error. The work can use `sleep`.

For #274 a copy is one more instance with a mailbox of its own, so a pool of threads needs nothing special for it.

## From open pull requests

These weren't in `main` when I read them:

- #993 (`8810be13`): a plugin is stopped by its time only, with the epoch tick and without fuel. 10 seconds and 128 MiB. The host of the spike does the same.
- #957 (`e33e3d5b`): files and connections with wasmtime-wasi, the limits on them for each plugin, and file calls that hang.
- #988 (`ee9d9070`): `http`, a function of the app that waits.
- #989 (`8b5506d5`): `ask_for_the_start` sets the current folder.
- #1058 (`0d93c66f`): nothing in it changes this choice.

## When to look at this again

When both of these are true:

- `std::thread` works in a stable Rust without extra downloads.
- One thread can be ended without the rest of the plugin. The component model only has an idea for ending a whole instance ([blast zones](https://github.com/WebAssembly/component-model/blob/main/design/mvp/FutureFeatures.md#blast-zones)), and that is a second copy again.

A plugin wouldn't have to change for it. What can go to a copy can also go to a thread.
