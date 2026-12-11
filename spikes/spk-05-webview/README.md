# SPK-05: webview audit spike

Throwaway Tauri 2 app that measures what the ADR in `docs/adr/0004-spk-05-webview-audit.md` needs:
meter rendering at 30 Hz, the memory cost of an extra webview window, drag and drop between
windows, and key capture. Not part of the product; delete it once the ADR is accepted.

The UI is plain HTML and JS in `ui/` so there is no frontend build. Rust is in `src-tauri/`, a
standalone crate with its own `[workspace]` and `target/`.

## Build

```sh
cd spikes/spk-05-webview/src-tauri
cargo build --release --features custom-protocol
```

## Automated bench

Set `SPK05_BENCH_OUT` and the app runs the bench and exits:

1. 1 window idle: memory and CPU.
2. Meters at 30 Hz from a Rust `Channel`: 8, 32 and 64 stereo meters, DOM and canvas renderers,
   JSON and raw-bytes payloads. Each phase records Channel arrival jitter, delivery latency,
   animation-frame intervals, draw time and CPU per process role.
3. The same 32 meters while a sync command blocks the main thread for 250 ms every 2 s.
4. Pop-out windows opened one by one (each draws 8 meters), memory after each, then CPU with all
   5 windows live, then memory after closing them.

Settings: `SPK05_PHASE_SECONDS` (default 10), `SPK05_LABEL`, `SPK05_NATIVE_DND=1` to keep Tauri's
native drag-drop handler on.

On Linux, run it in a headless nested KWin so nothing touches the desktop:

```sh
scripts/in-kwin.sh scripts/bench-matrix.sh        # X11 and Wayland, DMABUF on and off
scripts/in-kwin.sh scripts/interactive-tests.sh   # keys and drag and drop through xdotool
SPK05_NATIVE_DND=1 scripts/in-kwin.sh scripts/interactive-tests.sh
SPK05_DRAG=pointer scripts/in-kwin.sh scripts/interactive-tests.sh
KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 scripts/in-kwin.sh scripts/wayland-tests.sh
```

`wayland-tests.sh` runs the same checks on native Wayland, with input from `spk05-wl-input`
(KWin's fake-input protocol, which KWin only offers when permission checks are off).

On Windows and macOS, run the release binary with `SPK05_BENCH_OUT=<file>` set. On Windows,
`scripts/windows-drag-tests.sh` (Git Bash) runs the drag checks with input from `spk05-input`.

Raw results are in `results/`.
