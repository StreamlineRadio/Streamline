# SPK-01: WASM runtime for module logic

Throwaway spike for #127. It compares wasmtime with WIT components against Extism by running the same small guest in both. The results and the decision are in [ADR 0002](../../docs/adr/0002-wasm-runtime.md).

## What's here

| Path                        | What it is                                                                                                                                                                     |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `wit/module.wit`            | The world both guests implement: a `tick` and a `log` host import, and the exports `noop`, `add`, `call-host`, `echo`, `fib`, `spin` and `grow`                                |
| `guest-wit/`                | The guest as a component (`wasm32-wasip2`, wit-bindgen). It imports no WASI                                                                                                    |
| `guest-extism/`             | The same guest with the Extism PDK (`wasm32-unknown-unknown`)                                                                                                                  |
| `host-wit/`                 | wasmtime 51 host: compile, load, instantiate, call overhead, epoch and fuel interruption, memory limit, Cranelift or Pulley                                                    |
| `host-extism/`              | Extism 1.42 host with the same measurements, using Extism's timeout, cancel handle, fuel and memory limit                                                                      |
| `wit-modules/`              | A versioned `streamline:deck@1.0.0` package (`commands` and `client`), a waiting `dialogs` import, and the `deck-module` and `queue-module` worlds                             |
| `guest-modules/`            | The deck and queue components (`wasm32-wasip2`, wit-bindgen)                                                                                                                   |
| `host-modules/`             | wasmtime 51 host for the module API: JSON RPC through a mailbox per instance, queue-to-deck calls forwarded by the host, a host import that waits, and the per-call CPU budget |
| `baseline/`                 | An empty binary, to see what each runtime adds to the binary size                                                                                                              |
| `measure.sh`                | Builds everything and writes the results to `results/`                                                                                                                         |
| `macos-hardened-runtime.sh` | macOS only: ad-hoc signs both hosts with the hardened runtime and each JIT entitlement, then runs them                                                                         |

## Run it

Needs rustup. `rust-toolchain.toml` pins Rust 1.100.0 with both wasm targets, because wasmtime 51 needs Rust 1.97 or newer.

```bash
./measure.sh
./macos-hardened-runtime.sh   # macOS only, after measure.sh
```

Each host prints one `name<TAB>value<TAB>unit` line per measurement. Call overheads are the mean over 200,000 or 1,000,000 calls after a warm-up.
