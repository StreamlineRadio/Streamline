# SPK-02 probe: cpal device I/O

A throwaway probe for cpal 0.18.2. It opens one output or input stream, records every callback (frame count, `callback` and `playback`/`capture` instants, wall time) into a preallocated channel, and prints a summary. Output plays silence. Input keeps only a per-channel peak level, no audio.

Findings and the recommendation are in [`docs/adr/0003-spk-02-cpal-device-io.md`](../../docs/adr/0003-spk-02-cpal-device-io.md).

## Build

```sh
cargo build --release                                     # ALSA only
cargo build --release --features pulseaudio,pipewire,jack # all Linux hosts
```

The `pipewire` feature needs `libpipewire-0.3-dev`, `libspa-0.2-dev` and libclang. Without root you can unpack the two Debian packages (`apt-get download` and `dpkg-deb -x`) into a local folder, point the `prefix=` of their `.pc` files at it, and build with `PKG_CONFIG_PATH=<folder>/usr/lib/x86_64-linux-gnu/pkgconfig LIBCLANG_PATH=/usr/lib/llvm-19/lib`.

## Run

```sh
spk-02-cpal-io hosts
spk-02-cpal-io list --host alsa
spk-02-cpal-io output --device "alsa:hw:CARD=1,DEV=0" --format i32 --buffer 256 --seconds 10
spk-02-cpal-io output --host pipewire --format f32 --buffer 256
spk-02-cpal-io input --host pulseaudio --channels 1 --buffer 256
spk-02-cpal-io watch --host pulseaudio --seconds 30 --fresh-host true
```

Device ids are cpal `DeviceId` strings as printed by `list`. `--tone-channel <n>` writes a -12 dBFS sine into one output channel; only point it at a virtual sink (`pactl load-module module-null-sink ...`).

The summary prints the frame count of every callback, the wall-clock interval between callbacks, `playback - callback` (output) or `callback - capture` (input), the device rate against the stream clock in ppm, and the error callbacks grouped by message.

## Tests

```sh
cargo test
```

The unit tests cover the summary maths in `src/stats.rs`.
