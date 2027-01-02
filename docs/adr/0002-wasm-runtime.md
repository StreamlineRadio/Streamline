# ADR 0002: WASM runtime for module logic

- Status: accepted
- Date: 2026-12-10
- Issue: #127 (SPK-01)
- Spike: [`spikes/spk-01-wasm-runtime`](../../spikes/spk-01-wasm-runtime)
- Feeds: PLG-01, PLG-05, PLG-17, PKG-03

## Context

From Inc 2 every module's logic runs as WASM, built-ins included. The host calls into a module for `module_rpc(instanceId, interface, method, payload)`, and the module calls back into the host API. In Inc 4 plugins can also run DSP on the render path, under a watchdog (PLG-17). The runtime has to be picked before PLG-01 and PLG-05 start.

The two candidates were wasmtime with WIT components, and Extism. Extism runs on wasmtime too, so the real choice is between the component model with typed WIT interfaces, and Extism's bytes-in, bytes-out plugin layer on top of plain core modules.

## What I built

`spikes/spk-01-wasm-runtime/` has one small guest written twice: as a component with wit-bindgen, and as an Extism plugin with the Rust PDK. Both implement the world in `wit/module.wit`: two host imports (`tick` and `log`), and exports for an empty call, an add, a call that calls the host N times, an echo of a byte payload, `fib(30)` as a compute load, an endless loop to interrupt, and a `memory.grow`. Two host binaries run the same measurements against each runtime. `measure.sh` builds and runs everything. `macos-hardened-runtime.sh` checks the macOS entitlements.

A second part checks how the module API maps onto WIT. `wit-modules/` defines a versioned `streamline:deck@1.0.0` package and two worlds. `guest-modules/` builds a deck component that exports the deck commands, and a queue component that waits in a host dialog and then calls the deck through the host. `host-modules` runs them as separate instances, each with its own store. See [API fit](#api-fit-module_rpc-and-calls-between-modules) and [Host calls that wait](#host-calls-that-wait).

Versions: wasmtime 51.0.1, Extism 1.42.0 (which pins wasmtime 50.0.4), wit-bindgen 0.64, extism-pdk 1.4.1, tokio 1.54, Rust 1.100.0.

The runtime comparison was measured on GitHub-hosted runners, on the throwaway `spike/ci-probes` branch, one job per OS:

- Linux x64: `ubuntu-latest`, Intel Xeon 6975P-C, 4 vCPUs.
- Windows x64: `windows-latest`, AMD EPYC 7763, 4 vCPUs.
- macOS x64: `macos-15-intel`, Intel Core i7-8700B, 4 vCPUs, macOS 15.8. This runner was noisy: the same `fib(30)` with epoch checks took between 5.8 and 10.7 ms across the hardened-runtime runs in one job, so its absolute numbers are rough.
- macOS arm64: not measured. The `macos-latest` job waited an hour for a runner and was cancelled, twice (GitHub reported a capacity shortage for macOS arm64 runners).

I also ran everything on a local Linux desktop. That machine was busy with four other parallel builds (load average around 27 on 16 threads), so its absolute numbers were 1.5 to 2 times slower and I don't use them. The ratios between the runtimes were the same. The numbers in the two module API sections come from the same desktop on a quieter moment (load average around 7), as the range of the runs I did.

Call overheads are the mean over 200,000 or 1,000,000 calls after a warm-up. `fib(30)` is the median of 5 runs.

## Results

In each cell the first number is wasmtime with WIT, the second is Extism.

### Size

|                                                                                                                            | Linux x64         | Windows x64       | macOS x64         |
| -------------------------------------------------------------------------------------------------------------------------- | ----------------- | ----------------- | ----------------- |
| Host binary, stripped, default features                                                                                    | 18.4 MB / 23.1 MB | 18.7 MB / 22.3 MB | 16.8 MB / 21.4 MB |
| Host binary, wasmtime trimmed to `runtime`, `cranelift`, `component-model`, `pulley`, `std`, `wat`, `parallel-compilation` | 15.0 MB           | 15.4 MB           | 13.8 MB           |
| Empty Rust binary, for reference                                                                                           | 0.3 MB            | 0.1 MB            | 0.3 MB            |

The guest is 14.5 KiB as a component and 77.7 KiB as an Extism plugin (release, `opt-level = "s"`, stripped). The Extism guest is bigger because the PDK pulls in serde and its memory helpers, and every Extism plugin instance also loads Extism's kernel module next to it. A precompiled component (`Component::serialize`) is 54 KiB.

### Load and call overhead (Cranelift)

|                                                               | Linux x64         | Windows x64       | macOS x64            |
| ------------------------------------------------------------- | ----------------- | ----------------- | -------------------- |
| Compile from `.wasm`                                          | 8.0 ms / 36.8 ms  | 18.3 ms / 70.2 ms | 58.1 ms / 131.2 ms   |
| Load a precompiled component                                  | 0.15 ms / n/a     | 0.20 ms / n/a     | 0.32 ms / n/a        |
| Instantiate (Extism: instantiate plus first call)             | 18 µs / 78 µs     | 39 µs / 241 µs    | 64 µs / 420 µs       |
| Empty call                                                    | 281 ns / 3,471 ns | 628 ns / 3,405 ns | 1,369 ns / 8,496 ns  |
| Empty call with `concurrency_support(false)`, no epoch checks | 46 ns             | 81 ns             | 136 ns               |
| Empty call into a core module, for reference                  | 14 ns             | 21 ns             | 75 ns                |
| One host call from inside the guest                           | 58 ns / 1,214 ns  | 93 ns / 1,593 ns  | 177 ns / 3,063 ns    |
| Echo 64 B                                                     | 365 ns / 4,035 ns | 821 ns / 4,119 ns | 1,996 ns / 10,874 ns |
| Echo 1 KiB                                                    | 390 ns / 4,990 ns | 877 ns / 5,396 ns | 2,178 ns / 14,795 ns |
| Echo 64 KiB                                                   | 3.3 µs / 64.3 µs  | 4.3 µs / 124.1 µs | 10.2 µs / 259.4 µs   |
| `fib(30)`, no interruption checks                             | 2.6 ms            | 3.4 ms            | 7.6 ms               |
| `fib(30)`, epoch checks                                       | 3.0 ms / 3.0 ms   | 4.5 ms / 4.5 ms   | 10.5 ms / 9.9 ms     |
| `fib(30)`, fuel                                               | 3.9 ms / 5.5 ms   | 4.7 ms / 6.0 ms   | 11.5 ms / 16.2 ms    |

An Extism call costs 5 to 12 times a default component call, and 40 to 75 times one with `concurrency_support(false)`. A host call from the guest costs about 20 times as much. Each Extism call resets the kernel, copies the input into kernel memory, looks up the kernel's functions in the linker by name, sends a start and a stop message to Extism's global timer thread over a channel, and copies the output back. A host call allocates a block in guest memory for every return value. Code inside the guest runs at the same speed in both, since it's the same compiler.

Most of a component call's cost is the bookkeeping for component-model async. With `Config::concurrency_support(false)` an empty call drops from 281 ns to 46 ns on Linux. That row was measured without epoch checks. With epochs on, as decided below, a real call still costs about half as much with concurrency support off (see [Host calls that wait](#host-calls-that-wait)). The module runtime doesn't need component-model async: it calls each instance one call at a time.

### Interrupting a guest

|                                                                                              | Linux x64         | Windows x64       | macOS x64         |
| -------------------------------------------------------------------------------------------- | ----------------- | ----------------- | ----------------- |
| Endless loop with a 10 ms budget (10 ticks of a 1 ms sleep loop, or Extism's `with_timeout`) | 10.6 ms / 10.1 ms | 15.1 ms / 19.1 ms | 28.0 ms / 43.1 ms |
| From the watchdog firing to the call returning, median of 20                                 | 4.5 µs / 154 µs   | 20 µs / 86 µs     | 32 µs / 263 µs    |
| Same, worst of 20                                                                            | 13 µs / 274 µs    | 74 µs / 140 µs    | 253 µs / 4,066 µs |
| Endless loop with 10M fuel                                                                   | 1.8 ms / 4.1 ms   | 6.4 ms / 9.5 ms   | 13.2 ms / 27.2 ms |

How each one works:

- wasmtime: with `epoch_interruption(true)`, compiled code checks the engine's epoch at function entries and loop back-edges. Any thread can call `Engine::increment_epoch()`, which is one atomic increment. The guest traps with `Trap::Interrupt` at its next check once it's past the store's deadline.
- Extism: `Manifest::with_timeout`, or `CancelHandle::cancel()` from another thread. Both send a message to Extism's timer thread, and that thread increments the epoch. The extra thread hop is where the 86 to 274 µs on Linux and Windows comes from.
- Both offer fuel as a deterministic alternative. It costs more than epochs on compute-heavy code: on `fib(30)` epoch checks add 13% on Linux and 30% on Windows, fuel adds 47% and 36%. On the macOS runner it was 38% and 51%.
- On Windows the 10 ms budget took 15 ms, because `thread::sleep(1 ms)` sleeps about 1.5 ms there. On the macOS runner it took 28 ms. A watchdog that counts sleep ticks runs slow on both.

After the trap the two differ. A component instance refuses any further call (`cannot enter component instance`) and has to be instantiated again, which takes 18 to 64 µs. An Extism plugin stays callable: the next `add` returned the right answer. But whatever the guest was halfway through updating stays half-updated.

With a plain synchronous host call, a guest that's inside it when the watchdog fires is interrupted once the call returns. [Host calls that wait](#host-calls-that-wait) covers host calls that take long.

### Memory limit

Both cap linear memory per instance (16 MiB in the spike) and the instance survives going over it. With wasmtime's `StoreLimits` a `memory.grow` past the limit returns -1 to the guest, and the guest carries on. Extism turns it into a failed call with the error `oom`.

### Pulley, wasmtime's interpreter

Pulley runs wasmtime's own bytecode instead of machine code, so it needs no executable memory.

|                                     | Linux x64                    | Windows x64        | macOS x64         |
| ----------------------------------- | ---------------------------- | ------------------ | ----------------- |
| Empty call                          | 392 ns                       | 787 ns             | 2,003 ns          |
| One host call from inside the guest | 122 ns                       | 238 ns             | 786 ns            |
| `fib(30)`, no checks                | 33.2 ms (13 times Cranelift) | 49.1 ms (14 times) | 342 ms (45 times) |
| `fib(30)`, epoch checks             | 57.5 ms (19 times)           | 82.6 ms (18 times) | 536 ms (51 times) |

Fine for logic that mostly passes messages around. Too slow for DSP.

### macOS hardened runtime

wasmtime allocates code memory as plain anonymous memory, writes the machine code into it, then `mprotect`s it to read and execute. It doesn't use `MAP_JIT`. The probe ad-hoc signs both hosts with the hardened runtime (`codesign -s - --options runtime`) and one entitlement at a time, then compiles and runs the guest. `macos-hardened-runtime.sh` checks four cases (none, `allow-jit`, `allow-unsigned-executable-memory`, `disable-executable-page-protection`) for Cranelift and Pulley, plus an ad-hoc signed build without the hardened runtime as the control.

On macOS x64 the hardened runtime blocked nothing. wasmtime with Cranelift, wasmtime with Pulley and Extism all ran with every entitlement set, including none at all.

Apple Silicon is not measured. What the source says for it: without `MAP_JIT`, the hardened runtime only lets a process make anonymous memory executable with `com.apple.security.cs.allow-unsigned-executable-memory` (or the broader `disable-executable-page-protection`). Apple's `com.apple.security.cs.allow-jit` only covers memory mapped with `MAP_JIT`, so it shouldn't be enough on its own. Pulley needs no entitlement. The Intel result shows this reading is too strict for x64, so arm64 needs its own run of the script.

## API fit: module_rpc and calls between modules

The runtime comparison calls one guest through static `bindgen!` code. The module API is more dynamic than that: the webview calls `module_rpc(instanceId, interface, method, payload)` with a JSON payload, and modules call each other's interfaces through the host. The second part of the spike checks both paths with a deck module and a queue module that calls it.

Each module interface is its own versioned WIT package with two interfaces. The module that implements it exports `commands`. A module that requires it imports `client`: the same functions with the target instance id first. Every command returns `result<T, call-error>`, so the host's own failures come back the same way as the module's errors. The spike's package:

```wit
package streamline:deck@1.0.0;

interface types {
	record song-ref {
		id: u64,
		title: string,
	}

	variant call-error {
		unavailable,
		denied,
		unsupported,
		failed(string),
	}
}

interface commands {
	use types.{song-ref, call-error};

	load: func(song: song-ref) -> result<string, call-error>;
}

interface client {
	use types.{song-ref, call-error};

	load: func(deck: string, song: song-ref) -> result<string, call-error>;
}
```

In the real host API `call-error` belongs in a shared `streamline:host` package. A `client` interface is a mechanical copy of `commands`, so the SDK can generate it.

How the host routes a call:

- Each instance owns its `Store` and runs as a task that takes calls from a mailbox, one at a time. The host keeps a map from instance id to mailbox.
- Webview to module: `module_rpc` sends the call to the instance's mailbox. The instance looks up the export by interface name (`Instance::get_export_index`) and then the method, reads the parameter types from `Func::ty`, turns the JSON payload into `Val`s, calls `Func::call_async`, and turns the result back into JSON. The payload is an object keyed by the WIT parameter names. A payload that doesn't fit the WIT types is refused before the guest runs: `"id": "seven"` for a `u64` comes back as an error.
- Versions: wasmtime matches semver-compatible export names, so a request for `streamline:deck/commands@1.3.0` finds a module's `@1.0.0` export. Interfaces only grow within a major version, so a method that exists has the signature the caller expects. A method the module's version doesn't have, or a request for `@2.0.0`, comes back as `unsupported`.
- Module to module: wasmtime can't link a function from one store into another. The host defines each `<package>/client@<version>` import of the caller as a host function (`LinkerInstance::func_new_async`) that sends the call to the target's mailbox and waits for the reply. It reads the function names from the caller's component type, so it needs no bindings for the interface, and third-party interfaces work the same way. The `Val`s pass through as they are: the canonical ABI already checked them against the WIT types on the way out of the caller. A target that doesn't exist comes back as `unavailable`.
- Access: the host only defines a `client` import when the manifest's `requires` grants control over that interface, or `read` for one with commands that change nothing. A module that imports one it didn't declare fails to load. `denied` is for a command that the manifest doesn't allow, from a module's UI or from its logic.
- Loops: when A calls B and B calls A, both wait forever, because A only takes the next call once B has answered. The host has to pass the call chain along with each call and answer `unavailable` for a call into an instance that's already in it. The spike doesn't cover this.
- WIT resources (`own` and `borrow` handles) belong to one store and can't cross into another, so module interfaces only use plain data.

Cost for `deck.load`, a two-field record in and a string out:

| Path                                                      | Per call        |
| --------------------------------------------------------- | --------------- |
| Typed call through `bindgen!`                             | 520 to 690 ns   |
| `Func::call_async` with `Val`s                            | 610 to 655 ns   |
| JSON to `Val`s, the call, back to JSON                    | 930 to 1,045 ns |
| Webview RPC with JSON, through the instance's mailbox     | 1.8 µs          |
| Queue calls deck through the host, through both mailboxes | 4.0 to 4.6 µs   |

The dynamic call costs about the same as the typed one, and JSON adds about 400 ns. The tokio channel hops cost more than the calls. At the rates module logic runs at, none of this matters.

A generic export like `rpc(method, payload: list<u8>)` would be Extism's model again: every module decodes its own payloads, and the host can't check them against the interface.

The deck and queue guests format strings, and that already pulls in WASI: std's panic and allocation-failure messages go to stderr, so the components import parts of `wasi:cli`, `wasi:io` and `wasi:clocks`. The first guest only got away without them because it never allocates. `host-modules` defines those imports as traps (`Linker::define_unknown_imports_as_traps`). A guest that calls one traps, which is what a panic does anyway.

## Host calls that wait

Some host APIs wait: `dialogs` waits for the user, `library.read` for the DB, and a call into another module for that module. As plain synchronous host functions they'd block the module thread, and the guest would trap on return once its deadline had passed.

wasmtime handles this without component-model async. A guest called with `call_async` runs on a fiber. A host import defined as async (`bindgen!` with `imports: { default: async }`, or `func_new_async`) can then await. The fiber suspends, the module thread runs other instances, and the guest sees an ordinary blocking call: the queue guest calls `dialogs::pick_song()` like any other function. This works with `concurrency_support(false)` and needs nothing special in the guest.

The deadline stays a budget for the guest's own time:

- At the start of each call the host notes the time and sets the epoch deadline one tick ahead.
- Every async host import adds the time it waited to a `waited` counter in the store data.
- The epoch callback (`Store::epoch_deadline_callback`) runs once a tick. It returns `Trap::Interrupt` when the elapsed time minus `waited` is over the budget, and `UpdateDeadline::Continue(1)` otherwise.

With a 10 ms budget and a single-threaded tokio runtime as the module thread:

- The queue's `push-next` waits 300 ms in `pick-song`, then loads the song into the deck through the host. It returns the deck's answer after 300 ms, without a trap.
- While it waited, the same thread answered 154,000 to 165,000 RPCs to the deck.
- The queue's `spin` traps with `Trap::Interrupt` after 10.2 to 10.5 ms.

The fiber costs about 150 ns per call. Concurrency support costs more, on both paths (`deck.load`):

|                                | `concurrency_support(false)` | `concurrency_support(true)`, the default |
| ------------------------------ | ---------------------------- | ---------------------------------------- |
| `Func::call`, no fiber         | 460 to 490 ns                | 840 to 855 ns                            |
| `Func::call_async`, on a fiber | 610 to 655 ns                | 1,770 to 1,840 ns                        |

Component-model async would only be needed for several calls into one instance at the same time, or for guests that export `async` functions. Turning it on later doesn't break synchronous guests.

## Decision

Use wasmtime with WIT components for module logic.

- Engine: Cranelift, `epoch_interruption(true)`, `concurrency_support(false)`, and a `StoreLimits` memory cap per instance. Compile a module once at install and cache the serialized component. Loading it takes 0.15 to 0.32 ms instead of 8 to 58 ms.
- Calls: every call into a module goes through `call_async`, so the guest runs on a fiber. Each instance owns its store and takes calls one at a time from a mailbox. Host APIs that can wait (`dialogs`, `fs.user-picked`, `library.read`, calls into other modules) are async host imports, and a waiting instance doesn't hold up the others on the module thread.
- No WASI. A module's `Linker` gets the host interfaces of the plugin API and nothing else. A Rust guest built for `wasm32-wasip2` still imports parts of WASI once it allocates, so the host defines the `wasi:` imports as traps and refuses any other import it can't satisfy at load. (Since #943 a module gets all of WASI 0.2, see "As built".)
- Interfaces: the host API and module interfaces are WIT packages, with the major version of the manifest's `hostApi`. `implements` maps to an exported `<interface>/commands@<version>`, `requires` to an imported `<interface>/client@<version>`. The webview's `module_rpc` turns JSON into typed values from the component's type information. Rust guests use wit-bindgen.
- Watchdog (PLG-17): one engine-wide thread increments the epoch on a fixed period. Every call gets a budget in elapsed time, not in ticks (because of the Windows sleep granularity), minus the time it spent waiting in host imports. Since #811 this is the CPU time of the thread, so a computer that is busy with something else doesn't stop a healthy module. The epoch callback checks it every tick. A trap kills the instance: the host drops it, instantiates again (under 70 µs), restores the module's state from the store, and reports the crash.

Why not Extism:

- 40 to 75 times the cost per call (against a component call with concurrency support off) and about 20 times per host call, and we'd still have to define our own payload format and versioning on top of its byte buffers. WIT already is that: the host checks payloads against the interface's types and resolves versions by name.
- Every call sends two messages to a global timer thread. That's fine at UI rates, but it breaks the real-time rules (no locks, no allocation, no waiting) for DSP on the render thread.
- Cancelling goes through that same thread: a median of 86 to 263 µs from cancel to return, against 4.5 to 32 µs for a direct epoch increment.
- It lags wasmtime by a major version (Extism 1.42 is on wasmtime 50) and brings HTTP, filesystem and WASI features we'd have to keep switched off.
- What it does better: PDKs for many guest languages with small guests, and a plugin that stays callable after a timeout. The first matters less while built-ins and first-party plugins are written in Rust. The second hides half-updated state instead of dealing with it.

## As built

The runtime is in `crates/plugin-host` (PLG-05, #259). It follows the decision, on wasmtime 52.0.1. Some points came out different from the spike:

- Turns: the epoch callback answers `UpdateDeadline::Yield(1)`, not `Continue(1)`. A module that computes gives the thread back every tick of 10 ms. A hung module then holds up a call to another one for a tick, and not for its whole budget. tokio needs `global_queue_interval(1)` and `event_interval(1)` for this. With its defaults a call waited 0.3 s behind a hung module.
- Time: there is no `waited` counter. The host counts how long the future of a call is being polled. Waiting in a host function and the turns of other modules are not part of that, so a new host function doesn't have to count anything.
- After a trap the host does not instantiate again by itself. The module stays stopped until the user presses "Load again" in its window (#261), also when it is turned off and on or the layout changes in between. A module that hangs, also in its start, stops in the same way. One whose package can't be loaded, or is not the one that was installed, is stopped too, and its package is read again on "Load again" or when the module is turned off and on. `ModuleLifecycle` does this and keeps the reason in the store, in `streamline:module@1` under the id of the window.
- A window of a plugin that isn't installed says so and keeps its place in the layout, also when the plugin was turned off or hidden before it went. It shows the id, and the name from the last time the package was read here (in `settings`, under `moduleName.<id>`). Once the plugin is installed again it runs in the same window.
- Only the time ends a call that computes, and nothing counts instructions (#958). #259 asked for a limit on those too ("fuel"), because it stops a call after the same amount of work on every computer. Since #943 that limit was so high that the time was always over first, and the counting still made the code [slower and larger](#what-it-saves-to-not-count-instructions). The epoch check is at the start of every function and at every loop. So it also stops a loop without calls, a loop in the start of a module, and one in the code that makes room for what the host hands over. Code in the cache from before has another key, so it is compiled once more.
- Limits: a call may have the thread for 10 s. An instance gets 128 MiB of memory, and what it hands to the host in one call can be 16 MiB. 64 calls can wait for an instance. A start may take 30 s on the clock, so a few that compute at the same time have room for their 10 s. Until #943 a call had 1 s and an instance 16 MiB, which was too little for a module that reads files. The 10 ms budget of the spike is too short for this. On a desktop with 32 busy processes it ended 2 of 9,365 healthy calls of about 1 ms, because the computer gave the thread to another process halfway.
- Arguments: wasmtime checks the type of a `Val` while it writes it to the memory of the module, and gives up on the instance when the type is wrong. So the host checks the arguments first. Otherwise one module could crash another with a bad call.
- Packages are read on threads of their own, not on the background pool, at most 4 at once. The background pool can be busy with the library for an hour. A read that takes more than 30 seconds, the wait for its turn included, stops the module as one whose package can't be loaded.
- Compiling runs in a process of its own (#871, ADR 0006), one module at a time and on at most 4 threads at the lowest priority. At a quit that process is ended. #259 did it on threads of the app. wasmtime can't stop halfway, so a module that took too much memory took the app with it.
- What it takes to compile a module is estimated first, because wasmtime has no limit on it. Without that a file of 2 KB took more than 2 GB of memory. The logic can be 8 MB. The estimate is in bytes and follows what wasmtime makes of each part of the file. It can be 1.5 GB, for what stays in memory until all is compiled and the 4 largest functions, because 4 threads work at the same time. All functions together can be 15 GB, which is a limit on the time. Of 287 WASM files from other projects, the highest below 8 MB were estimated at 0.87 and 3.5 GB, and took 0.18 and 0.22 GB. The numbers were measured with wasmtime 52. A test compares them with the real memory of a compile, so it is red when an update of wasmtime needs more (#871). It stays an estimate, and there may be a kind of code that it misses. The limits of the process in which it is compiled are for that.
- A component can only be used in the component that it is written in. Following it any further would make the count much harder, and wit-component doesn't make anything else.
- The code of a module is kept after the first load, and ADR 0006 has what is checked before it is used. The first load of 2.4 MB takes 0.6 s, and the ones after it 9 ms. Debug builds take about 10 times as long to compile.

State and commands between modules are in `crates/plugin-host` too (PLG-07 and PLG-08, #262 and #263). `Modules` knows the interfaces that the app has, the instances that run and what the manifest of each allows. The section on calls between modules above describes most of it. This is new or different:

- State: a module imports `streamline:host/state` with `list`, `subscribe`, `publish` and `emit`, and exports `streamline:host/subscriber` with `receive`. Values are JSON texts, and the schema of the interface says which fields and events there are. A module may show what it `implements`. It may read what it `requires`, and its own state always.
- A subscriber only gets what it may read, with sequence numbers of its own, so a limited subscriber sees no gaps. While a module is busy its messages wait in the store. After 256 messages or 4 MiB of JSON it gets a snapshot instead. Events in between are lost. A single event always gets through to a module that keeps up. Live values come after the messages that were there first, so an old snapshot never undoes them.
- One call to `receive` has at most about 2 MiB. A larger snapshot arrives as an empty one, with a patch for each entry after it.
- Commands: the host checks the interface, the command, the access, the target and the payload. Only then does the command go in the mailbox of the target. The target does them in the order in which they got there.
- Limits: the arguments of a command may take 1 MiB, and so may its result. That is counted as it is in the memory of the module that gets it, with its own types, and not in JSON: 200,000 times `null` is 1 MB of JSON, and 2.4 MB as a `list<option<string>>`. All that an instance shows may be 1 MiB together, and so may the payload of an event.
- Two modules can have different versions of a type in which the same value is small for one and large for the other. The arguments count with the types of the target, and the result with those of the caller.
- Nothing interrupts the host while it checks a value, and all other modules wait for it. So the types of commands are prepared once, when the module loads, and the time for a check depends on the value only. A module may have 10,000 parts (types, fields and cases) in the types of its commands together, and as many in those that it calls. A name in them may be 100 bytes. Above that it doesn't load.
- The host also checks the result of a target against the type that the caller expects. wasmtime stops a caller that gets something else, and then a target could stop everyone who calls it.
- Loops: a call chain is not enough. When A calls B and B calls A at the same moment, neither is in the chain of the other, and both wait forever. So the host keeps which instance waits for which. An instance that starts to wait follows that from its target, and when it ends up at itself it gets an error. That error is `circular` and not `unavailable`, because the target is there and trying again doesn't help.
- `call-error` also has `busy` and `too-large`. A command needs all cases in its result, or the module doesn't load.
- Versions: `requires` names the major version only, so every minor version of the target will do. A command that the target doesn't have yet is `unsupported`, and a field that it doesn't have is missing from its state. Another major version is another interface.
- `crates/plugin-api` has the interfaces of the app, starting with `streamline:deck@1` and `streamline:now-playing-source@1` (#264), and `docs/plugins/interfaces.md` describes them.
- A package can bring interfaces that its maker made up, each described in a WIT file (#804). `docs/plugins/own-interfaces.md` has the format, the limits and the rule for new versions. The host reads the text itself and not the types of the component, because a component only shows the types of its commands, and has no state or events. It does compare the two for the commands. wit-parser was in the build already, through wit-bindgen.
- A description comes from anyone, and wit-parser doesn't limit everything. It does limit how deep types are, but a chain of interfaces behind a world fills its stack and ends the app, and worlds that include each other took 600 MB from 64 KiB. So the host refuses worlds, nested packages and more than 16 interfaces before the parser puts anything together. A file is at most 16 KiB, because a function with as many parameters as fit takes time with the square of that: 17 s for 64 KiB in a debug build, and 0.3 s for 16 KiB. A panic in a parser costs only the package that it was reading.
- The parser finds a package only by its exact version. A description names the host API of its maker, so the host puts its own version there when the major version is the same and the one of the maker isn't newer. An SDK can't do that with the files of its users, so `streamline:host` stays 1.0.0 for every 1.x of the host API (#360). `hostApi` in the manifest says what a plugin needs.
- The name of such an interface starts with the id of its plugin without the last part. That is all a package can show today. Once packages are signed, the signature shows that the id really belongs to that maker.
- A plugin only starts when every interface it requires is there. `offers.rs` works that out again each time a plugin is loaded, goes away, or is turned on or off. Until all plugins are loaded it doesn't stop one that misses something, so an update of the playlist doesn't close the plugins that use it. One that brings an interface doesn't start while another plugin of its maker is still being loaded, because the two may clash. When all are loaded they get their place in the order in which they were installed, each together with the plugins that bring what it needs. So a plugin that can't run changes nothing for the others. The search tries 100 plugins at most for each, and compares two descriptions only once. It doesn't find two plugins that only fit once both are there, which takes a maker whose descriptions grew apart and were joined again.
- A plugin that requires an interface of the app that this version doesn't have isn't started either, and its window says that this version of Streamline doesn't have it, and that a newer one may. No plugin can ever bring that one, so it doesn't wait for it.
- Not every instance is a module: the Deck is a part of the app until #338. So the app can do the commands of an interface itself (`Modules::do_commands_of`). It gets them for every instance that isn't a running module, with the same checks on the interface, the command and the access, and with the arguments in JSON. For the sender nothing is different.
- The UI sends commands with `module_rpc(senderId, instanceId, interface, method, payload)`. The host doesn't take the sender from a pop-out: its window label says which instance it is. The main window holds the UIs of all docked modules, so there the shell says which one asks.
- A UI may read what its module may read while that runs. When the module stops or starts again, the subscription of the UI starts over with a snapshot of what it may read then. The UI doesn't have to do anything for it.

What the logic of a module gets for itself is in host API 1.1 (#855):

- A few functions of WASI worked from here on, because without them a panic had no text and a `HashMap` ended the module: printing, the seed of a hash map, the two clocks, and an environment without variables or arguments. The others were still traps. #943 put a library in their place, see below.
- The time comes from WASI and not from an interface of the host, so `std::time` and the libraries that use it just work. The monotonic clock counts from the start of the instance.
- What a module prints waits in the host, 4,000 bytes at most, until the call is over. Then every line is one in the log. After a crash it is in the report of the crash instead. A panic prints its text last, so that is how it gets there.
- `log.write` has four levels. The text is a field of the line, in quotes and escaped, and never the line itself. So a module can't write a line that looks like that of another module or of the app. Secrets are masked before the text is cut at 1,000 characters, because half a secret isn't recognized. A line that a module prints without an end is cut at 4,000 bytes before that, so the host also drops its last word: that can be half a secret. An instance has 100 lines at once and one more each second.
- The files of the log have no limit of their own (one a day, and 14 are kept). So the modules have one in bytes, counted as they are in the file. A module with all its instances has 1 MB at once and then 25 bytes a second, about 2 MB a day. All modules together have 5 MB and 100 bytes a second, about 9 MB a day. One module that writes too much loses its own lines, and the others keep theirs. When all of them together are over the limit, the log names the module that wrote the most. The lines of the app don't count and always get in.
- What the host itself has to say about a module, it says once per instance. A module could repeat it with a timer.
- A module hears of a changed setting and of a timer with an export of its own (`settings-listener`, `timer-listener`). They are not in `world module`, so a module that doesn't have them loads as before. The host looks for them when it needs them.
- The value of a setting is that of the window, else that of the module, else the default in the manifest. The host leaves out what doesn't fit the manifest, with the same rules as the settings dialog. The values of a module are in the `settings` table under `windowDefaults.<module id>`, where the dialog keeps the defaults of a module. The settings that windows share, and those of a module without a window, are read there too.
- `language.text` gives a text from `ui/messages/` of the package, the files of the page (#859). The host reads the file for the language and the English one when it loads the module, 1 MiB each at most, and keeps the texts once for all instances. An SDK could also put the files in the logic at build time. Then every language is in the memory of the instance, the author has to list the files a second time, and every SDK needs the rules for a missing text. The module puts the values in the text itself, so a text that grows by that is in its own memory.
- The app asks the OS for its language once, at the start, and the webviews get it from there too. Before, the webview chose for itself. WebKitGTK goes by `LC_CTYPE` and doesn't know `LANGUAGE`, so with `LANGUAGE=nl` and an English locale the window was in English and the quit dialog in Dutch.
- On Linux the app goes by the rules of gettext, and not by the list of `sys-locale`. The first of `LC_ALL`, `LC_MESSAGES` and `LANG` that is set is the locale. That list goes on to the next one when the app doesn't have the language, so `LC_MESSAGES=C.UTF-8` with `LANG=nl_NL.UTF-8` gave Dutch. `LANGUAGE` goes before the locale, but not when that is `C` or `POSIX`. Two things differ from gettext: the locale is next when the app has none of the languages in `LANGUAGE`, and it doesn't have to be installed.
- Timers are in the state of the instance (16 at most, 10 ms or longer), so they go with it. A call that is late by a few intervals rings once. Ringing and hearing of settings are calls like any other, with the same limits on time and memory, and they take turns with the commands and the messages of the store.
- `messages.show` is for a module without a window. The messages are in the store under `streamline:module-messages@1`, apart from the toasts of the app. In that list 20 messages of a module could push out a question of the app. The main window shows them in a card with the name and the id of the module. The id is there because anyone can call a module "Streamline".
- A new card goes on top, so it moves none of the others. While the pointer or the focus is in the column nothing in it moves: what closes leaves a gap, and what is new waits. The column shows as many cards as fit in the window, with the number of modules that wait. It is below everything the app opens over the window, such as the warning of the status bar.
- The enums and the `setting` record in this part of the WIT can't change within 1.x. They can stay as they are, because something new gets a function of its own next to the old one. The value of a setting is a JSON text, so a new kind of setting fits in.
- An interface that a plugin brings goes a moment before its instances do. `publish` and `emit` gave `unknown-interface` then, and now `not-running`.
- The peer in `dev/test-module` is built with a copy of the WIT of host API 1.0.0. So its tests also show that a plugin from then still runs.

Files and connections are in host API 1.2 (#943). A plugin has the same rights as any program that the user starts. Whoever installs one takes that risk, and the host only limits the memory, the time and the queues.

- `wasi.rs` uses `wasmtime-wasi`, with only the part for WASI 0.2. That is what `std` in a module is built on, so `std::fs`, `std::net` and `std::thread::sleep` just work. A module still sees no environment variables, and what it prints still goes to the log. A module that imports something else of WASI, such as `wasi:http`, doesn't load. Before, it only crashed when it called that.
- The library gives a module a few folders and keeps it inside them. With `/` as such a folder a link to a full path didn't open, and Windows has no folder with all drives in it. So `files.rs` finds the path itself. The `/` that a module starts in is only a sign. The system opens the folder that a path is in, after it followed a link in the last part, and the library does the rest in that folder. That works the same for a drive or a network folder of Windows. Renaming, deleting and the like don't need the library, so they are the functions of Rust with the full path. On Windows that is also so in a folder that the module opened itself, and for listing one. Of an open folder on a network the library makes a path that doesn't exist, `UNC\server\music`.
- `std` takes the first `/` off before the host sees a path, so `list.txt` and `/list.txt` were the same. It does put the current folder in front of a path that isn't full. The SDK sets that folder to `/streamline:not-a-full-path`, so the host knows such a path and gives an error. The log says why, because an error of WASI has no text. Without the SDK the host only sees the difference on Windows. This makes the `logic.wasm` of the hello-module 26 KB larger before it is stripped.
- A file call waits on a thread of its own, and the thread of the modules goes on. 64 of them run at once for all plugins, and 16 for one plugin with all its instances. The next ones wait, and the host counts them and logs it once per plugin. Looking up the name of a server is one too. Nothing stops a call that hangs on a dead disk, so it keeps its place until the system gives up, also when its instance is gone. Without the 16, a plugin that is loaded again a few times would take all 64.
- The library starts such threads itself and counts none of them. So `file_calls.rs` gives out the places, and every function of `files.rs` is one job on one of the threads, in which the library does all its work. The file streams and the lookups are our own for the same reason.
- Closing a file can hang too, so that is also a file call, whoever has the file last: the module, a stream or a call. Deleting and renaming wait until the files are closed that the instance is done with, because Windows refuses a folder with an open file in it. Opening a file waits when it is the same one. That takes a second at most. At a quit the host leaves what hangs behind.
- An instance can have 256 files and connections open, a plugin with all its instances 512, and all plugins together 1,024. So one plugin leaves half of it for the others. The system has a limit for the whole app, and the decks and streams need room in it. Linux starts an app with 1,024 and macOS with 256, so the app asks for 10,240 at its start, or what the system allows when that is less. It doesn't ask for more, because some systems allow a billion and a program that the app starts gets the same limit. A place is free again when the file is really closed, also when its instance ended before that. WASI has no error for too many files, so that is `quota`. A socket has `new-socket-limit`.
- A write that fails is an "I/O error" in the module, also when the disk is full. `std` there doesn't ask the host what went wrong.
- The library reads a file from a place in it, so a module can open a named pipe but not read it.
- `wasmtime-wasi` and what it needs add 2.3 MB to the stripped app on Linux.

Requests over HTTP and HTTPS are in host API 1.2 too (#948), as `streamline:host/http`. A module can open connections itself, but for HTTPS it would need encryption and a list of certificates of its own.

- It is an interface of our own and not `wasi:http`. That one has many resources, with streams in both directions, and our SDK would have to hide all of them behind one function. Ours has one function, and one resource for the rest of the answer.
- `wasmtime-wasi-http` is the library for `wasi:http`. Its own encryption brings `webpki-roots`, with a license that isn't in `deny.toml`, and it trusts that list and not the system.
- The app uses `hyper` for the connection: HTTP/1.1, without its pool. The encryption is the same as for streams, `rustls` with the verifier of the system. All of these were in `Cargo.lock` already, `hyper` only for macOS. Looking up the server, the redirects and the limits are ours. `reqwest` does more, but it looks up names on threads that nobody counts. It also does the handshake on the thread of the modules, where a slow check of a certificate would hold up all of them.
- The `body` of an answer has the connection. There is no task for it: it only does something while the module waits for the answer or for more of it. So when the module doesn't read, the server has to wait. The connection closes with the `body`, at the end of the answer, and with the instance.
- Every connection takes a place among the 256, 512 and 1,024 open files, until it is closed. The handshake is a file call, because Windows and macOS can ask the network about a certificate and block the thread. When nobody waits for it any more it ends at once, but a check of the system that hangs keeps its thread and its place.
- The bodies of the open requests of a plugin have 32 MiB together, with all its instances, and those of all plugins 64 MiB. A body counts until its connection closes. The address, the method and the headers of a request have 64 KiB each, checked before the app reads them.
- Redirects are followed, also from HTTPS to HTTP. To another server the four headers that are for one server stay behind. To HTTP only the headers go along that every server may see, and a body doesn't. The conditions, such as `If-Match`, are among them: without its condition a request does something else. The list has what goes along and not what stays behind, because the app can't know what a header with a name of its own is for.
- One time limit goes for all of the request until the answer starts, redirects included. Otherwise 10 redirects could take 11 times as long. After that it is the limit for each `read`. An answer can take forever as long as something comes.
- A server with a few addresses gets a part of the time for each. Otherwise one of IPv6 that goes nowhere takes all of it.
- An error has a kind and a text. The text has the name and the port of the server and never the rest of the address, because a module puts it in the log and an address can have a password or a key in it.
- This adds 0.5 MB to the stripped app on Linux.

The folders of the user and of a plugin itself are in host API 1.2 as well (#949), as `streamline:host/folders`.

- A module sees no environment, so it can't know where the home folder is. WASI has a list of folders that a module may use, but no way to say which one has the music. So it is an interface of ours, with a function for each folder. Another folder can be a new function later.
- The host gives a path as the system writes it, and the SDK makes a `/` of every `\` on Windows. `std` in a module only splits at `/`. What the app itself gives, such as the path of a song, stays as it is, because a page shows that to the user.
- The own folder is `plugin-data/<id>` in the data folder of the app. An id can only be one name of a folder. The host makes the folder when the module asks for it, in a file call, or when the user opens it from the list of plugins. A link in its place could point to the folder of another plugin, so that is deleted and a real folder comes there. The log says where it pointed.
- The transaction that removes a plugin also writes down that its folder has to go. After that the installer deletes it, and only then forgets about it. The app can crash in between, and Windows keeps a folder with an open file in it. So the next start tries what is still written down. Installing the same plugin tries it too, and fails when the old folder can't go. Otherwise the new one would find what the user wanted to be gone, or lose its own files at a later start.

The name of a window is in host API 1.2 too (#1053), as `streamline:host/window-name`. The title of a window is the `title` of the manifest and then a name.

- The module sends the name, and the app doesn't ask for it. So a module that hangs holds up no title, and a name that changes, such as that of a device, needs nothing more.
- `set-first-free` is a function of its own because only the host knows all names. Two windows that start at the same moment would else both take the A. A name of the module that is behind one of the user counts as taken, because it is back once the user empties theirs.
- The host keeps the names, in the `settings` table under `windowNames.<module id>`. So a window has its whole title before its module runs, and a letter stays with its window. The first parts are there too, under `moduleTitle.<module id>`, and the `windowName` of the manifest under `moduleWindowName.<module id>`, for a window whose module isn't loaded or is gone.
- The names of a version that is only tried are not written, and the ones from before are back when it doesn't start. When a module becomes a singleton or is none any more, its names are dropped: they are of one window or of all of them.
- A name goes through the same rules as one that the user types. An instance has 10 at once and one more each second, because each one is written to the database. Of those that come quicker the last one of each window waits, or the title could stay on one that is over, such as that of a device. `set-first-free` is refused instead, because its answer is the name that the window has.

The count of the audio engine is in host API 1.2 too (#211), as `streamline:host/engine`. With it a module plans that a deck plays or stops in an exact frame, with `play-at` and `stop-at` of `streamline:deck@1`.

- A plan has a frame of the engine and not a time. Every other clock runs a little faster or slower, and a song that follows another has to start in the frame after its last one.
- The frame is a `u64` in WIT. A page gets a `number`, because JSON has no other one. That is exact up to 2^53 frames, which is 5,900 years.
- A planned start is for the deck, and a planned stop is for the song that it was planned on. The user can put another song in the deck before the frame comes, and an old stop must not cut that one off.
- The plans are commands of the deck and not of the engine. So they need the same `control` in the manifest as `play`, and the deck can refuse a plan when it has no song.
- The scheduler has 64 places. A module gets 16 of them, so one that goes wrong leaves room for others.
- When the engine has stopped, `now` gives an error and not the last frame. A plan on that frame would never run.

Background work is in host API 1.2 too (#952), as `streamline:host/background`. It runs in a second copy of the module, and ADR 0011 says why.

- The copy is one more store, made from the `InstancePre` that the instance was made from, so nothing is compiled again. It has a task of its own on the thread of the modules. `background::start` gives the host two numbers of functions and a value, and the host only passes them on to `run` in the copy. So another SDK can give them a meaning of its own.
- The instance has its work in its own state in the host. That is why the work stops with it, whatever ends it. Dropping one in the module waits until the copy is gone. That takes a turn of the thread, and then its memory is free for the next one. A file call that hangs stays behind, as with an instance that stops, and keeps its place among the 16 of the plugin and the 64 of all.
- Work can stop in the middle of a write, or while the system makes a file for it, and nothing stops the system. So the instance and its copies have one list of the files that are still closing. Whoever opens the same file, deletes or renames something or has no room for another file waits for them first, a second at most. Otherwise the last bytes of a recording could land in the next one with that name.
- The copy has the id of the instance, so it shows state and sends commands as the instance. For waiting on other modules it has a number of its own, because both can wait at the same time. The limits on the memory, open files, the log, the messages and the shown state are for the instance and its copies together.
- What the work sends and its end go through one queue for each instance, of 64 values and 1 MiB. The work waits when it is full. Commands have their own queue, so they aren't refused because of it. A crash of the work doesn't go through that queue: it ends the instance at once, also when that waits for something.
- `start` always gives a handle. When there are 8 already or the memory is full, the end of that handle says so. An error from `start` would be a second place where a plugin has to look. The host forgets work once the module heard its end, and a handle that the module keeps after that costs 32 bytes. wasmtime ends an instance with over 100,000 handles of any kind, which is a song every 3.5 minutes for 8 months. One that starts over 65,536 in one call ends too, because the host has all of that in its memory until the module heard it.
- A copy starts only when what the module has at its start, the value and 128 KiB more still fit in the memory. Otherwise its start would crash the instance.
- Each piece gets half a processor core. At every tick the host compares what the work computed since the last one with the time that went by, and has it wait for the rest. Each piece gets that and not all of them together, or one that computes a lot would make the sound of another stutter. The thread of the modules is still one core for everything.
- The 10 seconds of a call don't fit work that goes on for hours. So for a copy they start again each time that it calls the host. `Store::call_hook` of wasmtime counts those calls. The tick is one of them too, so the host takes that one off.
- `timers`, a subscription and `start` itself end the instance when background work uses them, with the reason in the log. They have no error that fits, and a new one would change a type that modules know already.
- What a copy prints is in the log as soon as the line is whole and the copy waits. The instance writes it at the end of a call, and that would be too late here.

Measured in a release build on a desktop with Linux, with the test module of 1.2 MiB of memory at its start:

| What                                                           | Result                              |
| -------------------------------------------------------------- | ----------------------------------- |
| Start of a copy, 1,880 times                                   | 0.03 ms, the slowest 1.0 ms         |
| From the command that starts it until the first value is there | 0.05 ms, the slowest 0.5 ms         |
| Memory of a piece that sleeps, 80 of them                      | 78 KiB each                         |
| Memory after 1,600 more starts and stops                       | 0.07 MiB more, and it stays there   |
| One piece that computes                                        | 50% of a core                       |
| 8 pieces that compute                                          | 100% of a core                      |
| A command meanwhile, to the same module or to another          | 7 ms, and 0.2 ms without the work   |
| A deck that plays for 2 minutes meanwhile, on the null backend | No late blocks, and none without it |

### What it saves to not count instructions

Measured for #958 in a release build on an idle desktop with Linux, with both versions in turns.

|                                                       | With fuel | Without |
| ----------------------------------------------------- | --------- | ------- |
| `fib(30)`, on a fast core                             | 5.2 ms    | 2.2 ms  |
| `fib(30)`, on a slow core of the same processor       | 5.5 ms    | 4.6 ms  |
| Fill 8 MiB with bytes and add them up, on a fast core | 4.5 ms    | 2.3 ms  |
| First load of the hello-module of the SDK, 224 KB     | 71 ms     | 57 ms   |
| Its code                                              | 883 KB    | 731 KB  |
| First load of a module of 2.4 MB                      | 0.71 s    | 0.56 s  |
| Its code                                              | 10.7 MB   | 8.7 MB  |
| First load of a module of 3.5 MB                      | 0.92 s    | 0.72 s  |
| Its code                                              | 13.9 MB   | 11.4 MB |

`fib(30)` is the function of the spike, called through the runtime as a command: the median of 200 calls, the same in three runs. The first loads are the median of 15 or more, on the fast cores and with 4 threads. The two large files are WASM from other projects, put in a component. Compiling them takes about 10% less memory.

## Consequences

- PKG-03 (macOS entitlements): on macOS x64 wasmtime needs no JIT entitlement under the hardened runtime. Apple Silicon is not measured, because no `macos-latest` runner picked the probe up in two tries. Until it is, plan for `com.apple.security.cs.allow-unsigned-executable-memory` on arm64, since wasmtime doesn't use `MAP_JIT`, and run `macos-hardened-runtime.sh` on an arm64 Mac before PKG-03 lands. If `allow-jit` or no entitlement turns out to be enough there, use that instead. Running modules on Pulley avoids the entitlement entirely, at 13 to 51 times slower compute.
- PLG-01 (host API): defines `call-error`, the `commands` and `client` convention, and which host imports are async. Module interfaces use plain data, no resources.
- PLG-08 (commands): calls between modules go through the target's mailbox, so the host needs the call-chain check against loops.
- PLG-17 (watchdog): a guest can be interrupted at any point in its own code, from another thread, within tens of microseconds (253 µs worst case on the macOS runner). Epoch checks cost 13% (Linux) to 38% (macOS) on a tight compute loop (`fib(30)`).
- Inc 4 DSP: don't pass audio as WIT `list<f32>` arguments and results. Lifting a returned list allocates a `Vec` on the host, which the RT thread isn't allowed to do. Use a core-module ABI on the same engine instead: the host writes the block into the guest's memory and calls `process(frames)`, about 14 to 21 ns per call on Linux and Windows. Check it with `assert_no_alloc` in that step.
- Toolchain (WS-01): wasmtime 51 needs Rust 1.97 or newer, and wasmtime raises its minimum Rust version regularly, so the workspace toolchain has to stay recent. The workspace is on Rust 1.100.0 (`rust-toolchain.toml`), which is enough. Guests need the `wasm32-wasip2` target.
- App size: wasmtime adds about 14 to 15 MB to the stripped app binary with a trimmed feature set. Most of that is Cranelift.
- Other guest languages: components can be built from C, Go, C#, Python and JS, but those toolchains are less mature than wit-bindgen for Rust, and JS and Python components are large because they embed an interpreter. They may also call WASI while running. Since #943 that works for WASI 0.2. That's for the SDK work to check per language, not a blocker.

## Open questions

- Apple Silicon is not measured, so the entitlement wasmtime needs under the hardened runtime there is open (see PKG-03 above). Run `macos-hardened-runtime.sh` on an arm64 Mac before PKG-03 lands.
