# ADR 0010: a microphone in the engine (AUD-08)

- Status: accepted. It ran on Linux only, against a private sound server and in simulated time (see Not measured)
- Date: 2026-12-30
- Issue: #209 (AUD-08)
- Feeds: #356, #357 and #358 (the Microphone module)
- Builds on: ADR 0003, ADR 0009

## Context

The Microphone module needs an input device that stays open, a choice of its channel, push-to-talk that doesn't cost the first syllable, and a second way out so that the DJ can hear it. The module and its window come later. This is what they talk to.

## Decision

### Push-to-talk only moves a gain

The device records for as long as the window is there and the module is on. So the first syllable is already in the graph when the button goes down, and the sign of the system that the app listens stays on. The gain goes up and down over 10 ms, like every other gain. When the module is off or the window goes, the device closes.

Each Microphone window of the layout is a microphone with a device of its own. A device is open once in the app, so two windows can't share one.

### Two ports

| Port      | What it gives                                           | Connected by itself to |
| --------- | ------------------------------------------------------- | ---------------------- |
| `out`     | the microphone after the button                         | the master             |
| `monitor` | the microphone before the button, with `selfMonitor` on | the monitor            |

Both are connections in the routing of the layout, so the user can lead them elsewhere. There is one limit to that: `monitor` has sound before the button is down, and no such sound ever gets on air. On air is the master, and whatever an encoder has as its own input (#239). This holds for every routing, for every way from one to the next, and with an engine that stalls (`crates/broadcast/src/wiring.rs`):

- A connection from `monitor` that leads on air, over whatever nodes and buses, is silent.
- An encoder can't have `monitor` itself as its input, and neither the monitor of the app.
- A node that this sound went into, straight or through others, counts as full of it for as long as it is there, also when the connection or the microphone is long gone. A delay holds on to it for seconds. When such a node gets led on air, or an encoder takes it as its input, it starts over empty.
- When a new connection would lead that sound on air over an old one that still fades out, it waits until that one is gone. An encoder that gets such an input hears the master until then. If the engine stalls and nothing fades out, the monitor starts over empty too.

A new microphone starts off air. One that loses its device goes off air after a second at most, so it never comes back on air by itself. Whether it is on air isn't stored.

### Its device

Finding, opening and closing goes as for the Local Outputs: on a thread for each audio host, outside every lock (`crates/broadcast/src/microphones.rs`). They are other threads than those of the outputs, so a microphone that hangs holds up no speaker. Nothing waits for them, except a quit, for a second at most together with the outputs.

A device that is gone is looked for after 1 s, and then after twice as long every time, up to 10 s. When it is in the list of devices again it is looked for at once, and it comes back off air. Another one never takes its place by itself: that could be a microphone in another room. A microphone on the default device takes the one that is the default then.

A microphone is never the clock of the engine when the clock is on Auto.

### Its buffer

The callback takes 64 to 256 frames, whatever the outputs take. The host decides in the end: `bufferFrames` in the store says what it became. On PipeWire the smallest buffer of all the streams that belong together counts for all of them, so there the outputs get smaller callbacks too.

## In the store

`streamline:microphone-input@1`, under the id of the window: `deviceId`, `deviceName`, `status` (`opening`, `open`, `missing` or `denied`), `channelCount`, `bufferFrames`, `isTalking` and `meter`, its instance in `streamline:meters@1`. The meter has the microphone at its gain, whether it is on air or not.

The settings are those of the window, in the layout: `deviceId` (`null` is the default device), `channels` (`[0]` for one channel on both sides, `[0, 1]` for a stereo pair), `bufferFrames`, `gainDb` (up to 24, and `null` is silence) and `selfMonitor`.

## Measured

### Delay

On a PipeWire of its own without hardware, with a square wave as the microphone and the headphones as the clock. In ms, from the sample in the callback of the microphone:

| Buffer     | To the stream, median | highest of 200 | To the headphones |
| ---------- | --------------------- | -------------- | ----------------- |
| 64 frames  | 14                    | 18             | 34                |
| 128 frames | 16                    | 18             | 38                |
| 256 frames | 19                    | 21             | 46                |

"To the stream" is until the encoders can read it. "To the headphones" is what `pw-record` has of the output next to the microphone. Converters and drivers of real hardware come on top. In simulated time, without the buffers of a sound server, it is 11, 13 and 15 ms, and 31, 32 and 35 ms (`a_smaller_buffer_brings_the_microphone_sooner`).

Most of it isn't the buffer: a reserve of at least 256 frames, the block of the engine, 2 ms of the limiter and the 1024 frames in front of the output.

### Cost

In a release build a microphone at 48 kHz costs 13 µs for each block of 5333 µs: 12.2 µs for its resampler and 0.8 µs for its three gains and its meter. At 44.1 kHz it is 14 µs.

## Consequences

- Threads: at most one for each audio host that has something to do for a microphone, and one more for a host that is asked for its default device.
- The DJ doesn't hear himself through a node that an encoder has as its input, just as he doesn't through the master. A connection from `monitor` to the app's monitor still works.
- The fades of a change take a block longer than before, so that the limiter of the monitor is empty when they are over.
- A new kind of node that holds sound falls under the rule by itself. A bus that holds some doesn't: it has to be empty when the fades are over, and start over when the engine stalls, as the monitor does.

## Not measured

- Real microphones, Windows and macOS. That a system denies the microphone was only tested with a made-up error.
