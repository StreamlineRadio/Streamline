# ADR 0002: WASM runtime for module logic

- Status: accepted
- Date: 2026-12-10
- Issue: #127 (SPK-01)
- Feeds: PLG-01, PLG-05, PLG-17, PKG-03

## Context

From Inc 2 every module's logic runs as WASM, built-ins included. The host calls into a module for `module_rpc(instanceId, interface, method, payload)`, and the module calls back into the host API. In Inc 4 plugins can also run DSP on the render path, under a watchdog (PLG-17). The runtime has to be picked before PLG-01 and PLG-05 start.

The two candidates were wasmtime with WIT components, and Extism. Extism runs on wasmtime too, so the real choice is between the component model with typed WIT interfaces, and Extism's bytes-in, bytes-out plugin layer on top of plain core modules.

## What I built

`spikes/spk-01-wasm-runtime/` has one small guest written twice: as a component with wit-bindgen, and as an Extism plugin with the Rust PDK. Both implement the world in `wit/module.wit`: two host imports (`tick` and `log`), and exports for an empty call, an add, a call that calls the host N times, an echo of a byte payload, `fib(30)` as a compute load, an endless loop to interrupt, and a `memory.grow`. Two host binaries run the same measurements against each runtime. `measure.sh` builds and runs everything. `macos-hardened-runtime.sh` checks the macOS entitlements.

Versions: wasmtime 51.0.1, Extism 1.42.0 (which pins wasmtime 50.0.4), wit-bindgen 0.64, extism-pdk 1.4.1, Rust 1.100.0.

All numbers below were measured on GitHub-hosted runners, on the throwaway `spike/ci-probes` branch, one job per OS:

- Linux x64: `ubuntu-latest`, Intel Xeon 6975P-C, 4 vCPUs.
- Windows x64: `windows-latest`, AMD EPYC 7763, 4 vCPUs.
- macOS arm64: `macos-latest`. TODO: no runner picked the job up before this PR (GitHub reported a capacity shortage for macOS arm64 runners). A retry on `macos-latest` and `macos-15-intel` is queued on `spike/ci-probes`.

I also ran everything on a local Linux desktop. That machine was busy with four other parallel builds (load average around 27 on 16 threads), so its absolute numbers were 1.5 to 2 times slower and I don't use them. The ratios between the runtimes were the same.

Call overheads are the mean over 200,000 or 1,000,000 calls after a warm-up. `fib(30)` is the median of 5 runs.

## Results

In each cell the first number is wasmtime with WIT, the second is Extism.

### Size

| | Linux x64 | Windows x64 | macOS arm64 |
|---|---|---|---|
| Host binary, stripped, default features | 18.4 MB / 23.1 MB | 18.7 MB / 22.3 MB | TODO |
| Host binary, wasmtime trimmed to `runtime`, `cranelift`, `component-model`, `pulley`, `std`, `wat`, `parallel-compilation` | 15.0 MB | 15.4 MB | TODO |
| Empty Rust binary, for reference | 0.3 MB | 0.1 MB | TODO |

The guest is 14.5 KiB as a component and 77.7 KiB as an Extism plugin (release, `opt-level = "s"`, stripped). The Extism guest is bigger because the PDK pulls in serde and its memory helpers, and every Extism plugin instance also loads Extism's kernel module next to it. A precompiled component (`Component::serialize`) is 54 KiB.

### Load and call overhead (Cranelift)

| | Linux x64 | Windows x64 | macOS arm64 |
|---|---|---|---|
| Compile from `.wasm` | 8.0 ms / 36.8 ms | 18.3 ms / 70.2 ms | TODO |
| Load a precompiled component | 0.15 ms / n/a | 0.20 ms / n/a | TODO |
| Instantiate (Extism: instantiate plus first call) | 18 µs / 78 µs | 39 µs / 241 µs | TODO |
| Empty call | 281 ns / 3,471 ns | 628 ns / 3,405 ns | TODO |
| Empty call with `concurrency_support(false)` | 46 ns | 81 ns | TODO |
| Empty call into a core module, for reference | 14 ns | 21 ns | TODO |
| One host call from inside the guest | 58 ns / 1,214 ns | 93 ns / 1,593 ns | TODO |
| Echo 64 B | 365 ns / 4,035 ns | 821 ns / 4,119 ns | TODO |
| Echo 1 KiB | 390 ns / 4,990 ns | 877 ns / 5,396 ns | TODO |
| Echo 64 KiB | 3.3 µs / 64.3 µs | 4.3 µs / 124.1 µs | TODO |
| `fib(30)`, no interruption checks | 2.6 ms | 3.4 ms | TODO |
| `fib(30)`, epoch checks | 3.0 ms / 3.0 ms | 4.5 ms / 4.5 ms | TODO |
| `fib(30)`, fuel | 3.9 ms / 5.5 ms | 4.7 ms / 6.0 ms | TODO |

An Extism call costs 5 to 12 times a default component call, and 40 to 75 times one with `concurrency_support(false)`. A host call from the guest costs about 20 times as much. Each Extism call resets the kernel, copies the input into kernel memory, looks up the kernel's functions in the linker by name, sends a start and a stop message to Extism's global timer thread over a channel, and copies the output back. A host call allocates a block in guest memory for every return value. Code inside the guest runs at the same speed in both, since it's the same compiler.

Most of a component call's cost is the bookkeeping for component-model async. With `Config::concurrency_support(false)` an empty call drops from 281 ns to 46 ns on Linux. The module runtime calls modules synchronously from its own thread, so it doesn't need that support.

### Interrupting a guest

| | Linux x64 | Windows x64 | macOS arm64 |
|---|---|---|---|
| Endless loop with a 10 ms budget (10 ticks of a 1 ms sleep loop, or Extism's `with_timeout`) | 10.6 ms / 10.1 ms | 15.1 ms / 19.1 ms | TODO |
| From the watchdog firing to the call returning, median of 20 | 4.5 µs / 154 µs | 20 µs / 86 µs | TODO |
| Same, worst of 20 | 13 µs / 274 µs | 74 µs / 140 µs | TODO |
| Endless loop with 10M fuel | 1.8 ms / 4.1 ms | 6.4 ms / 9.5 ms | TODO |

How each one works:

- wasmtime: with `epoch_interruption(true)`, compiled code checks the engine's epoch at function entries and loop back-edges. Any thread can call `Engine::increment_epoch()`, which is one atomic increment. The guest traps with `Trap::Interrupt` at its next check once it's past the store's deadline.
- Extism: `Manifest::with_timeout`, or `CancelHandle::cancel()` from another thread. Both send a message to Extism's timer thread, and that thread increments the epoch. The extra thread hop is where the 86 to 274 µs comes from.
- Both offer fuel as a deterministic alternative. It costs more than epochs on compute-heavy code: on `fib(30)` epoch checks add 13% on Linux and 30% on Windows, fuel adds 47% and 36%.
- On Windows the 10 ms budget took 15 ms, because `thread::sleep(1 ms)` sleeps about 1.5 ms there. A watchdog that counts sleep ticks runs slow on Windows.

After the trap the two differ. A component instance refuses any further call (`cannot enter component instance`) and has to be instantiated again, which takes 18 to 39 µs. An Extism plugin stays callable: the next `add` returned the right answer. But whatever the guest was halfway through updating stays half-updated.

A guest that's inside a host call when the watchdog fires is interrupted once the host call returns. The host side has to keep its own calls short.

### Memory limit

Both cap linear memory per instance (16 MiB in the spike) and the instance survives going over it. With wasmtime's `StoreLimits` a `memory.grow` past the limit returns -1 to the guest, and the guest carries on. Extism turns it into a failed call with the error `oom`.

### Pulley, wasmtime's interpreter

Pulley runs wasmtime's own bytecode instead of machine code, so it needs no executable memory.

| | Linux x64 | Windows x64 | macOS arm64 |
|---|---|---|---|
| Empty call | 392 ns | 787 ns | TODO |
| One host call from inside the guest | 122 ns | 238 ns | TODO |
| `fib(30)`, no checks | 33.2 ms (13 times Cranelift) | 49.1 ms (14 times) | TODO |
| `fib(30)`, epoch checks | 57.5 ms (19 times) | 82.6 ms (18 times) | TODO |

Fine for logic that mostly passes messages around. Too slow for DSP.

### macOS hardened runtime

wasmtime allocates code memory as plain anonymous memory, writes the machine code into it, then `mprotect`s it to read and execute. It doesn't use `MAP_JIT`. The probe ad-hoc signs both hosts with the hardened runtime (`codesign -s - --options runtime`) and one entitlement at a time, then compiles and runs the guest.

TODO: not measured yet, the macOS job never got a runner. What the source says: without `MAP_JIT`, the hardened runtime only lets a process make anonymous memory executable with `com.apple.security.cs.allow-unsigned-executable-memory` (or the broader `disable-executable-page-protection`). Apple's `com.apple.security.cs.allow-jit` only covers memory mapped with `MAP_JIT`, so it shouldn't be enough on its own. Pulley needs no entitlement. `macos-hardened-runtime.sh` checks all four cases (none, `allow-jit`, `allow-unsigned-executable-memory`, `disable-executable-page-protection`) for Cranelift and Pulley, plus an ad-hoc signed build without the hardened runtime as the control.

## Decision

Use wasmtime with WIT components for module logic.

- Engine: Cranelift, `epoch_interruption(true)`, `concurrency_support(false)`, and a `StoreLimits` memory cap per instance. Compile a module once at install and cache the serialized component. Loading it takes 0.15 to 0.2 ms instead of 8 to 18 ms.
- No WASI in the linker. A module's `Linker` gets the host interfaces its manifest capabilities allow and nothing else.
- The host API and module interfaces are WIT packages, versioned along with the manifest's `hostApi`. `implements` and `requires` map to exported and imported WIT interfaces. Rust guests use wit-bindgen. The guest component built for `wasm32-wasip2` imports no WASI interfaces as long as it doesn't use them.
- Watchdog (PLG-17): one engine-wide thread increments the epoch on a fixed period, and every call into a module gets a deadline. Measure the deadline in elapsed time, not in ticks, because of the Windows sleep granularity. A trap kills the instance: the host drops it, instantiates again (under 40 µs), restores the module's state from the store, and reports the crash.

Why not Extism:

- 40 to 75 times the cost per call (against our engine config) and about 20 times per host call, and we'd still have to define our own payload format and versioning on top of its byte buffers. WIT already is that.
- Every call sends two messages to a global timer thread. That's fine at UI rates, but it breaks the real-time rules (no locks, no allocation, no waiting) for DSP on the render thread.
- Cancelling goes through that same thread: 86 to 274 µs from cancel to return, against 4 to 74 µs for a direct epoch increment.
- It lags wasmtime by a major version (Extism 1.42 is on wasmtime 50) and brings HTTP, filesystem and WASI features we'd have to keep switched off.
- What it does better: PDKs for many guest languages with small guests, and a plugin that stays callable after a timeout. The first matters less while built-ins and first-party plugins are written in Rust. The second hides half-updated state instead of dealing with it.

## Consequences

- PKG-03 (macOS entitlements): expect `com.apple.security.cs.allow-unsigned-executable-memory` in the app's entitlements, because wasmtime doesn't use `MAP_JIT`. TODO: confirm with `macos-hardened-runtime.sh` on a macOS runner before PKG-03 lands. If it turns out `allow-jit` is enough, use that instead, since it's the narrower entitlement. Running modules on Pulley avoids the entitlement entirely, at 13 to 19 times slower compute.
- PLG-17 (watchdog): a guest can be interrupted at any point in its own code, from another thread, within tens of microseconds. Epoch checks cost 13% (Linux) to 30% (Windows) on a tight compute loop (`fib(30)`: 3.0 against 2.6 ms, and 4.5 against 3.4 ms).
- Inc 4 DSP: don't pass audio as WIT `list<f32>` arguments and results. Lifting a returned list allocates a `Vec` on the host, which the RT thread isn't allowed to do. Use a core-module ABI on the same engine instead: the host writes the block into the guest's memory and calls `process(frames)`, about 14 to 21 ns per call. Check it with `assert_no_alloc` in that step.
- Toolchain (WS-01): wasmtime 51 needs Rust 1.97 or newer, and wasmtime raises its minimum Rust version regularly, so the workspace toolchain has to stay recent. Guests need the `wasm32-wasip2` target.
- App size: wasmtime adds about 15 MB to the stripped app binary with a trimmed feature set. Most of that is Cranelift.
- Other guest languages: components can be built from C, Go, C#, Python and JS, but those toolchains are less mature than wit-bindgen for Rust, and JS and Python components are large because they embed an interpreter. That's for the SDK work to handle, not a blocker.
