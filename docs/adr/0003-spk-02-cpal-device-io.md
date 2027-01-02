# ADR 0003: cpal device I/O (SPK-02)

- Status: accepted. The Windows and macOS findings are from source, not measured (see Open questions)
- Date: 2026-12-10
- Issue: #128 (SPK-02)
- Spike: [`spikes/spk-02-cpal-io`](../../spikes/spk-02-cpal-io)
- Feeds: AUD-01, AUD-03, AUD-07, AUD-24, the mic module (Inc 3)

## Context

The engine needs four things from cpal before AUD-01 (device output), AUD-03 (render thread), AUD-07 (latency-correct playhead), AUD-24 (clock source) and the mic module (Inc 3) get built:

- the output latency each host reports, for the playhead;
- what a request for 256-frame buffers turns into, per host and device;
- how input channels are exposed, for mic channel select;
- what a lost or newly plugged device looks like.

This ADR records what cpal 0.18.2 actually does, then decides how the engine uses it.

## How I measured

The probe opens one stream, records every callback into a preallocated channel and prints a summary. Output plays silence. Input keeps a per-channel peak level and nothing else. Each run is 48 kHz, 10 s for output and 5 s for input, with the probe at normal thread priority (no `realtime` feature).

Machine: Debian 13, kernel 6.12, ALSA 1.2.14, PipeWire 1.4.2 with the PulseAudio layer and WirePlumber. The PipeWire graph runs at 48 kHz with quantum 1024 by default (min 32, max 2048). Other apps had streams open during the runs, as on a normal desktop.

Devices, by class:

- onboard HDA codec, analog out and line in (raw ALSA: i16/i32, 2 channels only);
- USB DAC with powered speakers (raw ALSA: i16 only);
- USB microphone with a headphone out (raw ALSA: i32, mono capture only);
- USB webcam microphone (raw ALSA: i16, mono);
- USB wireless headset, the default sink and source, held by PipeWire;
- PipeWire null sinks, for the 8-channel layout test and for device loss.

The macOS and Windows rows are from the cpal source and docs, not measured. Hosted CI runners have no real audio hardware. #128 accepts source reading for these two platforms for now; the follow-up below measures them.

## Findings on Linux

### Hosts

`cpal::default_host()` picks PipeWire, then PulseAudio, then ALSA, but only the hosts whose cargo features are on. Without features it is ALSA only.

- ALSA (always built, links `libasound`). Lists 117 PCMs here: hint devices like `default`, `pulse` and `null`, plus every card as `hw:` and `plughw:`, each twice (by card name and by index). `default` and `pulse` both go through PipeWire. A card PipeWire is using fails with `DeviceBusy`. It can't see PipeWire nodes such as virtual sinks.
- PulseAudio (feature `pulseaudio`). A pure Rust protocol client, no `libpulse` at build or run time. Works against `pipewire-pulse`. Lists sinks, sources and sink monitors; device ids are the sink and source names, which stay the same across restarts.
- PipeWire (feature `pipewire`). Links `libpipewire-0.3.so.0` at load time and needs `libpipewire-0.3-dev`, `libspa-0.2-dev` and libclang to build. Lists nodes, including other apps' playback streams (a music player shows up as an output "device"). The device list is a snapshot taken in `Host::new()`.
- JACK (feature `jack`): no JACK server here, not measured. JACK is post-MVP (POST-38).

### Output: what a 256-frame request turns into

`BufferSize::Fixed(256)` unless noted. "Latency" is `playback - callback` from `OutputCallbackInfo`, p50 (p99).

| Host and device                       | Callback frames       | `stream.buffer_size()` | Latency ms    | Notes                                                   |
| ------------------------------------- | --------------------- | ---------------------- | ------------- | ------------------------------------------------------- |
| ALSA `hw:` onboard codec              | 256                   | 256                    | 5.98 (5.98)   |                                                         |
| ALSA `hw:` onboard codec, Fixed(64)   | 64                    | 64                     | 1.98 (2.00)   | 12 xruns in 10 s at normal priority                     |
| ALSA `hw:` onboard codec, Fixed(1024) | 1024                  | 1024                   | 21.98 (21.98) |                                                         |
| ALSA `hw:` onboard codec, Default     | 8192                  | 8192                   | 171.3 (171.3) |                                                         |
| ALSA `hw:` onboard codec at 44.1 kHz  | 256                   | 256                    | 6.51 (6.53)   | 3 xruns                                                 |
| ALSA `plughw:` onboard codec, f32     | 256                   | 256                    | 5.98 (5.98)   | plug converts f32 to i32                                |
| ALSA `hw:` USB DAC                    | 256                   | 256                    | 15.96 (16.00) |                                                         |
| ALSA `hw:` USB DAC, Default           | 241                   | 241                    | 15.00 (15.06) |                                                         |
| ALSA `hw:` USB mic headphone out      | 256                   | 256                    | 16.85 (17.33) | callbacks land on 1 ms USB frames: interval p50 5.00 ms |
| ALSA `default` (PipeWire plugin)      | 170                   | 170                    | 13.5 (17.5)   | bursty, see below                                       |
| ALSA `default`, Default               | 512                   | 512                    | 33.4 (46.6)   |                                                         |
| ALSA `pulse`                          | 170                   | 170                    | 10.6 (18.7)   | bursty                                                  |
| PulseAudio                            | 256, first two 512    | 256                    | 21.4 (22.6)   |                                                         |
| PulseAudio, Default                   | 1024, first one 96000 | 960                    | 1995 (1998)   | a 2 s buffer                                            |
| PipeWire, default sink                | 256                   | 256                    | 10.67 (10.67) | first callback 37 ms after `play()`                     |
| PipeWire, Fixed(64)                   | 64                    | 64                     | 6.67 (6.67)   |                                                         |
| PipeWire, Fixed(1024)                 | 512                   | 1024                   | 16.00 (16.00) | another client held the quantum at 512                  |
| PipeWire, Default                     | 512                   | 1024                   | 16.00 (16.00) |                                                         |
| PipeWire, idle onboard digital sink   | 256                   | 256                    | 5.33 (5.33)   | first callback 232 ms after `play()` (sink resume)      |
| PipeWire at 44.1 kHz                  | 235 or 236            | 256                    | 10.67 (10.67) | PipeWire resamples, so the size varies                  |

What this means:

- On raw `hw:` devices cpal sets period = request and buffer = 2 periods, and the callback is exactly the request. The latency is about one period plus the hardware FIFO, and USB adds about 10 ms.
- Through ALSA's PipeWire and Pulse plugins a 256 request becomes 170-frame periods. The callbacks come in bursts: interval p50 5.30 ms and min 0.01 ms, against 3.54 ms on average. Every run starts with 14 to 272 `BackendError: snd_pcm_avail_delay ... I/O error` reports right after `play()`.
- `BufferSize::Default` is never what we want: 171 ms on the onboard codec, 2 s on the PulseAudio host.
- `stream.buffer_size()` is a hint. It was wrong for PulseAudio Default (960 against 1024-frame callbacks) and for PipeWire Default (1024 against 512).
- Raw `hw:` devices only offer integer formats here (i16 or i32), and cpal does no conversion. `plughw:` and the servers accept f32.
- The first callbacks on ALSA run while the buffer prefills and report `playback == callback`, so every ALSA latency series has a min of 0.

### Output latency timestamps

| Host                              | `callback` clock                                                                                                           | `playback - callback` is                                        | Measured here                                                                                              |
| --------------------------------- | -------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| ALSA `hw:`                        | `htstamp` of the last period interrupt (or the audio link timestamp if the hardware has one), counted from stream creation | `snd_pcm_delay`: frames queued plus the driver's hardware delay | flat: 6.0 ms onboard, 16 to 17 ms USB                                                                      |
| ALSA via PipeWire or Pulse plugin | `htstamp` if the plugin gives one, else `Instant::now()`                                                                   | the plugin's delay                                              | jittery: 13.5 ms p50, 0 to 18.7 ms                                                                         |
| PulseAudio                        | `Instant::now()`                                                                                                           | `sink_usec` plus queued bytes, polled and interpolated          | 21.4 ms p50, 21 to 25 ms                                                                                   |
| PipeWire                          | `pw_stream_get_time_n().now`, `CLOCK_MONOTONIC`                                                                            | `pw_time.delay`, the graph's own estimate                       | flat within a run: 10.67 ms at quantum 256 on a USB headset, 5.33 ms on the onboard sink, 0 on a null sink |
| JACK (source)                     | `jack_get_time()`                                                                                                          | port playback latency range, max over ports                     | not measured                                                                                               |

cpal clamps `playback` so it never goes backwards. `StreamInstant` origins differ per host, so instants from two streams can't be compared.

I also fitted frames delivered against the `callback` clock to see if it gives the device rate. Over 10 s windows two runs on the same device differed by up to 2240 ppm (USB DAC: -2222 and +18), and xruns pull it down. It is not a drift estimate. Drift correction has to come from ring fill, as decision 57 already says.

### Input and channel layouts

Fixed(256), latency is `callback - capture`, p50 (p99).

| Host and device                  | Request   | Result              | Latency ms                | Level                                            |
| -------------------------------- | --------- | ------------------- | ------------------------- | ------------------------------------------------ |
| ALSA `hw:` USB mic               | 1 ch i32  | 256 frames          | 5.81 (6.31)               |                                                  |
| ALSA `hw:` USB mic               | 2 ch      | `UnsupportedConfig` |                           |                                                  |
| ALSA `hw:` USB mic, Fixed(64)    | 1 ch      | 64 frames           | 1.77 (2.27)               | 8 xruns in 5 s                                   |
| ALSA `plughw:` USB mic           | 2 ch f32  | 256 frames          | 0.48 (0.98)               | mono copied to both                              |
| ALSA `hw:` onboard line in       | 2 ch i32  | 256 frames          | 0                         | `callback` and `capture` are 0 on every callback |
| ALSA `hw:` onboard line in       | 1 ch      | `UnsupportedConfig` |                           |                                                  |
| ALSA `hw:` webcam mic            | 1 ch i16  | 256 frames          | 5.67 (6.00)               |                                                  |
| ALSA `default`                   | 1 or 2 ch | 170 frames          | 7.3 to 8.0 (11.3 to 12.4) | 2 ch: mono copied to both                        |
| PulseAudio, mono source          | 1 ch      | 256 frames          | 13.2 (18.6)               |                                                  |
| PulseAudio, mono source, Default | 2 ch      | 8192 frames         | 2005 (2011)               | mono copied to both, first callback after 2 s    |
| PipeWire, mono source            | 1 ch      | 256 frames          | 8.00 (8.00)               |                                                  |
| PipeWire, mono source            | 2 ch      | 256 frames          | 8.00 (8.00)               | signal on channel 1 only, channel 2 silent       |

Channel layouts:

- Raw `hw:` devices expose their real channel count and nothing else: a mono USB mic is 1 channel, the onboard line in is 2. Asking for another count fails with `UnsupportedConfig`.
- `plughw:`, the ALSA plugins and the PulseAudio host accept any channel count from 1 to 31 at any rate, and the server or plugin remixes. The PipeWire host offers only the node's own count and rate, but still accepts other counts and rates and converts.
- The remix differs per host. Mono opened as stereo is copied to both channels by ALSA and PulseAudio, and lands on channel 1 only with the PipeWire host.
- cpal exposes no channel map or channel names on any host. The PulseAudio host always sends a standard positional map for 1 to 8 channels (mono, stereo, ..., 7.1) and sequential `AUX` positions above 8.
- 8-channel test: a null sink with 8 `AUX` channels stands in for a multi-channel interface in PipeWire's pro-audio profile. `pw-cat` writes a -12 dBFS tone into channel 3 only. The PipeWire host opened at 8 channels gets the tone on channel 3 at -12.0 dBFS and nothing elsewhere. Opened at 1 or 2 channels it gets silence: the AUX channel is not mixed down. The PulseAudio host gets silence at 8, 2 and 1 channels, because its 7.1 positional map doesn't match the `AUX` positions. The same mismatch on output: a tone the PulseAudio host wrote into channel 3 of that sink arrived on `AUX0` and `AUX1` at -15 dBFS.

### Device loss and hotplug

I can't unplug hardware from here, so loss is a PipeWire null sink that I unload 2 to 4 s into a stream (`pactl unload-module`), with `pactl list sink-inputs` before and after.

| Host                                                       | What happened                                                                                                                                                                                                                             |
| ---------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| PulseAudio, output                                         | The server moved the stream to the default sink. Callbacks went on, no error.                                                                                                                                                             |
| PulseAudio, input from the sink's monitor                  | Callbacks went on, no error.                                                                                                                                                                                                              |
| ALSA `pulse` PCM (`PULSE_SINK` set)                        | Same: moved to the default sink, no error.                                                                                                                                                                                                |
| PipeWire, output or input bound to the node                | The stream was left unlinked (`sink 4294967295`) and callbacks stopped. No error at all until I dropped the stream, which reported `DeviceNotAvailable`.                                                                                  |
| ALSA `hw:`                                                 | Not tested. From source: `POLLHUP`/`POLLNVAL` or state `Disconnected` reports `DeviceNotAvailable` once and the stream thread exits. With `timeout: None` the poll waits forever, so a device that just stops answering is never noticed. |
| PipeWire `sink_default`, `output_default`, `input_default` | From source: `DeviceChanged` when the default changes, `DeviceNotAvailable` when there is no default left.                                                                                                                                |

The PipeWire host also reported `DeviceNotAvailable` every time I dropped a healthy stream bound to a specific node (9 out of 9 runs), at the moment of the drop. Streams on `output_default` or `input_default` never did (0 out of 7).

Hotplug: cpal has no add or remove event, so I polled `devices()` every 250 ms while a sink appeared and disappeared.

| Host                          | Saw the change                                                  | Cost per poll |
| ----------------------------- | --------------------------------------------------------------- | ------------- |
| PulseAudio, same `Host`       | yes, within one poll                                            | 10 to 14 ms   |
| PipeWire, same `Host`         | no, the list is a snapshot                                      | 0 ms          |
| PipeWire, new `Host` per poll | yes, within one poll                                            | 11 ms         |
| ALSA                          | doesn't see server nodes at all; a USB card plug was not tested | 32 to 41 ms   |

## Findings on macOS and Windows (from source, not measured)

Everything in this section is from reading cpal's source and docs. None of it was run on a Mac or a Windows machine.

CoreAudio:

- `callback` is the render callback's `mHostTime`. `playback = callback + (buffer frame size + kAudioDevicePropertyLatency + kAudioDevicePropertySafetyOffset)`, read once at build. The two latency properties are read through `AudioUnitGetProperty` on the AUHAL unit with failures turned into 0, so if AUHAL doesn't answer them, `playback - callback` is just the buffer. This needs a check on a Mac.
- `Fixed(256)` is checked against `kAudioDevicePropertyBufferFrameSizeRange` and then set as the device's buffer frame size, which is device-wide. `Default` keeps whatever the device has. `stream.buffer_size()` reads the live value.
- cpal sets the device's physical format or nominal sample rate to the requested rate and doesn't restore it. Other apps on that device are affected.
- Channels are the sum over the device's stream configuration; one config per rate range, with the full count. No channel map. Opening fewer channels than the device has is not confirmed by the source.
- Device loss: a `kAudioDevicePropertyDeviceIsAlive` listener reports `DeviceNotAvailable` and stops the stream. A nominal sample rate change reports `StreamInvalidated`. Only output streams built from `default_output_device()` follow the default and report `DeviceChanged`.

WASAPI:

- Always shared mode, hard-coded. Exclusive mode needs our own WASAPI code or ASIO.
- `callback` is the QPC from `IAudioClock::GetPosition`. `playback = callback + (frames written - device position) + GetStreamLatency()`. This includes the pipeline latency.
- `Fixed(n)` only sets the ring size passed to `Initialize`. The callback period stays the device period (usually 10 ms) and the callback frame count varies by design (buffer minus padding). `stream.buffer_size()` returns the device period, not the request and not the callback size. No `IAudioClient3` low-latency path.
- Output accepts 48 kHz on a 44.1 kHz mix format (auto-convert). Input does not: a capture rate that the mix format doesn't have fails with `UnsupportedConfig`.
- Input offers only the mix format's channel count.
- Device loss shows up when the audio thread's calls fail with `AUDCLNT_E_DEVICE_INVALIDATED`: `DeviceNotAvailable`, and the thread exits. Streams on the default device get `StreamInvalidated` when the default changes but keep calling the data callback until dropped.

All hosts: cpal has no device-added or device-removed notification. Apps poll `devices()` and match by `DeviceId`.

## Decision

Use cpal 0.18 with the rules below. Every host broke at least one assumption the engine would otherwise make (callback size, `buffer_size()`, latency at startup, or the error path), so the rules apply on all platforms.

### Hosts

On Linux, build with the `pipewire` and `pulseaudio` features and keep cpal's default order: PipeWire when its daemon runs, then PulseAudio, then ALSA.

- The PipeWire host had the steadiest callbacks, a flat latency and the shortest server input path (8 ms, against 13 ms on PulseAudio). It was the only server host that passed channel 3 of an 8-channel device through. Its silent stall on device loss is covered by the clock rules below.
- PulseAudio is the fallback on systems without PipeWire. It needs no system library.
- When the ALSA host is in use, list `hw:` and `plughw:` devices and leave out the `default` and `pulse` plugin PCMs: 170-frame bursts, error floods at start, and no per-device choice.
- Linking `libpipewire-0.3` is a packaging cost. deb and rpm depend on `libpipewire-0.3-0`, CI installs `libpipewire-0.3-dev libspa-0.2-dev clang`, and PKG checks the oldest distro we support (cpal turns on the pipewire-rs `v0_3_53` feature). If that check fails, drop the `pipewire` feature and ship PulseAudio plus ALSA. The cost is no `AUX` channel beyond the first two and a jitterier latency.
- The PipeWire host lists other apps' playback and record streams as devices. AUD-01 needs a filter; `description().driver()` is empty for those streams but also for some virtual devices.

### Buffer size

Always request a fixed size: `BufferSize::Fixed(256)` (decision 34), or for an output the size that the user picked in `audio.bufferFrames` (#213, see ADR 0009). On `UnsupportedConfig`, retry with the nearest size inside the device's `SupportedBufferSize::Range`. Use `Default` only as a last resort and log it: it gave 171 ms to 2 s here. The clock watchdog scales with the callback length, so it still works on a `Default` stream.

Never assume the callback size equals the request or `stream.buffer_size()`. We saw 170, 235, 236, 241 and 512, and WASAPI varies by design (from source). The render thread keeps writing 256-frame blocks into the SPSC ring, and the device callback copies out whatever it is asked for. Size the ring for the largest callback a host can produce (PipeWire's max quantum is 2048 here), not for 256.

### Formats

Ask for f32. Raw ALSA devices here only offer i16 or i32, so the output and input copies convert. The engine stays at 48 kHz. The servers and `plughw:` resample on their own; a raw device without 48 kHz isn't supported.

### Playhead (AUD-07)

On each output callback, read the device latency as `playback - callback`. The position the listener hears is frames rendered, minus frames still in our ring, minus the latency in frames.

- Smooth the latency (median over the last 0.5 s). The ALSA plugin and PulseAudio paths jitter by 5 to 19 ms.
- Ignore the first 100 ms: ALSA reports 0 while it prefills.
- Treat 0 as unknown and keep the last good value (a null sink reports 0).
- On macOS (from source, not measured), check during AUD-07 that the value is more than the buffer. If it isn't, read the device latency properties ourselves.

### Clock and device loss (AUD-24)

The error callback is not a reliable loss signal. PipeWire stalls without a word, PulseAudio moves the stream to another device, ALSA reports once and stops, and WASAPI default-device streams keep calling back after `StreamInvalidated`. So:

- the engine runs a watchdog on the clock device. Once the first callback has arrived, no callback for `max(100 ms, 3 × the last callback's length)` counts as lost, and the clock switches to the timer at the next block. The length is the callback's own frame count over the sample rate, not `stream.buffer_size()`, which was wrong on PulseAudio and PipeWire. The threshold scales because `Default` gives 171 ms callbacks on raw ALSA, and a flat 100 ms would fire on every one. Before the first callback the grace is 3 s (a suspended sink took 232 ms to start, a PulseAudio `Default` input 2 s);
- pass `Some(timeout)` to `build_*_stream`; on ALSA it is the poll timeout, and `None` blocks forever;
- `Xrun` counts an underrun; `BackendError` is only counted (the ALSA plugins send dozens at start); `DeviceNotAvailable` and `StreamInvalidated` mean drop the stream and fall back; `DeviceChanged` shouldn't happen because we never open default-following devices;
- errors from a stream we are dropping are ignored (PipeWire sends `DeviceNotAvailable` on every drop of a node-bound stream);
- the error callback can run on the audio thread, so it only pushes to a lock-free queue.

### Device ids and hotplug

Store the `DeviceId` string, never an index or a display name. Bind outputs and the clock to a concrete device, not to PipeWire's `sink_default`, `output_default` or `input_default`.

Poll `devices()` every 1 to 2 s on a background thread, with a fresh `Host` per poll on PipeWire. A bound id that disappears counts as lost even if its stream still runs (PulseAudio moved it). The id coming back is how v2's auto-return finds the device.

### Mic channel select (Inc 3)

Open the input at the device's own channel count (`default_input_config().channels()`, but on ALSA the most that the card's `hw:` device takes, because cpal prefers stereo there) and pick mono channel N or a stereo pair inside the engine. Never ask the host for fewer channels: raw ALSA rejects it, the servers remix it, and through PulseAudio channel 3 of an `AUX` device never arrived at all.

Default the mic buffer to 256. 64 worked on a raw USB mic (1.8 ms) but gave 8 xruns in 5 s at normal priority, so 64 and 128 wait for RT priority (#558).

## Consequences

Built so far, in `crates/audio` (AUD-24 #186, AUD-01 #191, AUD-07 #192, AUD-09 #193, OUT-01 #340, #542, #558, AUD-01b #200):

- Linux builds cpal with the `pipewire` and `pulseaudio` features and keeps cpal's order. `crates/audio` also depends on the `pipewire` crate that cpal uses, to read the default sink and to hear of devices, and on the `pulseaudio` crate that cpal uses, to tell a device from the same one plugged in again. The binary links `libpipewire-0.3.so.0` (0.3.53 or later) at load. The packaging check on the release binary passed: `ldd` finds it, a PulseAudio-only session plays through PulseAudio, and without the library the binary doesn't start.
- The `audio.host` setting (in `crates/core` and the app) picks Auto, PipeWire, PulseAudio or ALSA. A chosen host that isn't there falls to the next one in cpal's order, a toast names both, and the setting keeps the chosen host. A new host reopens the output on that host's default device while the engine runs. A host picked while no engine runs is stored, and a toast says it applies the next time the audio starts.
- `list_devices` gives the outputs and the inputs, and opens none of them. On ALSA it lists only `hw:` and `plughw:` cards. On PipeWire the outputs are the sinks and the inputs are the nodes that record, so other apps' streams and the aliases that follow the default are left out. What an output plays (a monitor) is not offered as an input. Devices with the same id are listed once. An input has its number of channels; cpal has no names for them. On ALSA the number is unknown until the device opens, because cpal opens the device to ask.
- Two devices of one model have the same name. `DeviceNames` in `crates/core` gives the later one a number, "USB Audio (2)", and that is the name that every list, window, menu and message gets. A number belongs to a device id for as long as the device is there, picked in a window of any layout, or picked as the clock. The setting `audio.deviceNames` keeps it over a restart. A device that is gone and picked nowhere is forgotten, and the next one can have its number. One that is there but not picked can get a lower number at the next start. A device that the system gives another name keeps its number too, unless a device that had that name before has it already. The number doesn't show while no other device has had the new name.
- The device list is in the store, as `streamline:audio-devices@1`, and follows the devices that come and go (`DeviceWatch`). No host tells cpal of a change, so a thread at the lowest priority asks every 2 s, and publishes only what is different. What it asks depends on the host:
  - PipeWire: a connection of our own hears of every device and of the default. Only when it heard something is there a new cpal host with a new list.
  - ALSA: `/proc/asound/cards` and `/proc/asound/pcm`. A change there is looked at twice, because a new card can't be opened until udev has set its permissions.
  - PulseAudio, WASAPI and CoreAudio: the list itself, over the host that is already open.
  - When the first host has no devices, the next one is used and stays open. The hosts before it get another chance after 2 s, then after waits that double up to 60 s. Once the app has opened a device on one of them, it gets its chance at the next look, so the list and the output don't stay on two hosts. Opening them all again at every look left a connection to PulseAudio behind each time.
- The watch costs 0.006 % of a core on PipeWire, 0.005 % on ALSA and 0.04 % on PulseAudio, or 0.05 % while the app has a stream there (60 s in a release build, against a private sound server with virtual devices). Not measured on Windows and macOS.
- A host that hangs keeps only its watch thread, and the thread that opens and closes the outputs on it (ADR 0009): the list stays as it was, and audio, commands and quitting go on. Only picking an output on that host waits, until the user picks another one or another host. Quitting waits at most 1 s for the outputs to close. Another host in the settings gets a thread of its own. At 16 threads that hang, no more start.
- An open device that is gone from the list counts as lost, on every host. So does a device that went and came back between two looks: PipeWire gives it another `object.serial` and PulseAudio another index. The sound servers say nothing to a stream that is open:
  - PulseAudio (17.0, and PipeWire's own PulseAudio server) moves the stream to another device. It does that when the device goes, when the default changes while the stream is on the default device, and when somebody moves it in a mixer. An input that records from another device than the chosen one counts as lost in all three cases. While the app has a stream on PulseAudio, every look asks for the indexes of the devices and for the device of each of our inputs, over a connection of our own. The list can be of another host at that moment, as when PipeWire came up after the app.
  - PipeWire leaves the stream on the old device, where it is silent from then on. It doesn't move it. It still calls the stream back while another device plays, and stops when there is none. While the list is of another host, nothing tells that such a device is gone, and the stream only counts as stalled.
  - ALSA, WASAPI and CoreAudio report `DeviceNotAvailable`.
- An output without a stored id on Windows and macOS follows the default device there, so it isn't lost when the device goes that was the default at first. An input always opens a concrete device.
- `DeviceInput` records an input with all its channels, at 48 kHz when the device can and at its own rate when it can't. On macOS it always keeps the device's own rate, because cpal would change it for every program. The callback converts to f32 and copies into a ring of 16,384 frames, or more for a device that brings a lot at once (ADR 0009). It drops the oldest frames and counts them. `InputPort` picks the channels and converts the rate (ADR 0009). An input that is lost records nothing more, so a stream that the server moved never lets another microphone on air for longer than the 2 s between two looks. On ALSA the number of channels is the most that the `hw:` device of the card takes: `default_input_config()` prefers stereo, and gave 2 for a card with 8 channels and 2 for a microphone with one.
- Several outputs and inputs can be open at once, each with a stream, a ring and a clock state of its own. The same device a second time gives `AlreadyOpen`.
- A refused microphone is an error of its own, `PermissionDenied`. Windows says it when the device opens. macOS gives silence instead of an error, so the app asks for the authorisation status first. `Info.plist` has the text for the question that macOS asks at the first input.
- With no stored device id the output opens a concrete device, and `list_devices` marks that one as the default. On PipeWire it is the node that `default.audio.sink` in the `default` metadata names, read at open with a 2 s timeout. On ALSA it is the first `plughw:` card, never the `default` PCM. On PulseAudio it is the sink cpal gets for `@DEFAULT_SINK@`. Without a default sink or card the output doesn't open (`NoDefault`).
- An output opens with the size in `audio.bufferFrames`, 256 by default, or the nearest size in its range when that is outside it, then the host default, with a warning. Formats are tried in the order f32, i32, i16. A device with one channel is refused, and so is one without 48 kHz.
- The device callback copies from an rtrb ring of 16,384 frames inside `assert_no_alloc`. A device that takes a lot at once gets a larger one (ADR 0009). The stream is built with a 2 s timeout.
- The error callback marks the clock lost on `DeviceNotAvailable` and `StreamInvalidated`, counts `Xrun` as a device underrun, counts `BackendError` in its own `device_backend_errors` counter (#603) and ignores everything else. Errors from a stream that isn't live (not started yet, or being dropped) are ignored. Only `RealtimeDenied` counts for those too, once per stream, in `device_realtime_refusals` and in `realtimeFallbacks` of health: cpal reports it before the stream is live.
- The device callbacks ask for real-time priority (#558). cpal does it with its `realtime` feature, and through rtkit on Linux (`realtime-dbus`). On ALSA it asks for `hw:` and skips every `plug` PCM, so `crates/audio` asks for `plughw:` cards itself, in the first callback. On PipeWire cpal asks on a thread of its own, on WASAPI before the first callback, and CoreAudio starts the thread with it. PulseAudio callbacks stay at normal priority: they run on the thread of the `pulseaudio` crate that talks to the server, which allocates, locks and logs.
- Every request to rtkit sets `RLIMIT_RTTIME` for the whole process to one buffer of the thread that asks. A device with 64 frames makes that 1.3 ms, and a render thread that needs longer for a block gets SIGXCPU. The app catches that signal, because it ends a process that doesn't.
- The clock watchdog is as decided: 3 s of grace before the first callback, then `max(100 ms, 3 × the last callback's length)`. AUD-09 added one thing. A device that went quiet past the watchdog is stalled, not lost: the engine follows it again at its next callback. A device that reported an error stays lost until a new device attaches.
- The playhead smooths `playback - callback` as decided (median of the last 0.5 s, first 100 ms skipped, 0 means unknown). It is the frames read, minus the frames queued in the device ring, minus the limiter lookahead, minus that latency. With several outputs it is the one of the first that plays. The host buffer is not subtracted on its own, because the reported latency already contains it. A host that reports 0 makes the playhead read up to one host buffer (256 frames, 5.3 ms) high.
- A lost output is looked for after 1 s, then with growing waits up to 10 s (#340). The list of devices, which is at most 2 s old, says that a device is back, and then it is looked for at once and the waits start over (#1038). One that stays in the list without opening keeps its waits, and a list from before the loss doesn't count. A device the user picked opens again once its host lists it. A window that played on the default device gets the one that is the default now, also when another Local Output plays on that already, so that both play there. When that one doesn't open it gets the device it had, once that is back. The clock moves to the device at its first callback, also on air. The switch itself costs the stream nothing, on the way to the timer and on the way back. A block that the engine renders too late on the timer is 5 ms of silence in the stream, which mostly happens without real-time priority. `clock-fault.e2e.ts` (#576) checks this on the decoded stream. With real-time priority it allows no late block. Without it, it allows the ones the app counted, at most 15 in a row (80 ms) and 1 s in all.
- A full device ring drops the newest block and counts it in `sink_dropped_blocks`, because an rtrb producer can't drop the oldest.
- Every Local Output window plays on a device of its own choice, and windows with the same device share its stream (AUD-09b, #202, ADR 0009).
- The user picks the clock: automatic, the timer or an open device. Every other device follows it with a resampler of its own. ADR 0009 has how (AUD-24b, #201).

Not built, with an issue:

- The microphone (AUD-08, #209). The engine can do it, but nothing in the app opens an input yet.
- Mic channel select is Inc 3.
- The deb and rpm depending on libpipewire and libdbus (`libdbus-1-3`, on Fedora `dbus-libs`), and the AppImage bundling them: PKG-06 (#380) and PKG-09 (#372).

## Open questions

- All latency numbers here are what cpal reports. I didn't do a loopback measurement, so they show what the playhead would use, not what a listener hears.
- AUD-07: check the CoreAudio latency path on a Mac.
- Measure on real Windows and macOS hardware when the app first plays audio there (the first AUD-01 run on each). The probe builds on both without features. Replace the "from source" findings with measured rows, and check the two rules that depend on them: the CoreAudio latency being more than the buffer (AUD-07) and WASAPI's variable callback size.
- cpal issues worth reporting upstream (not filed): ALSA capture on the onboard HDA codec reports 0 for `callback` and `capture` on every callback; the PipeWire host gives no error when its node disappears and reports `DeviceNotAvailable` on every drop of a node-bound stream; the PipeWire host leaves out nodes of the class `Audio/Source/Virtual`, which some effect programs use for their microphone; the PulseAudio host has no way to stop the server moving a stream or to use an `AUX` channel map; the `pulseaudio` crate keeps its thread and its connection when a host is dropped, so every new PulseAudio host leaves one behind; `play()` of the PulseAudio host waits for the first data without a limit.
