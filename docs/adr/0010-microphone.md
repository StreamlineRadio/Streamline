# ADR 0010: a microphone in the engine (AUD-08)

- Status: accepted. It ran on Linux only, against a private sound server and in simulated time (see Not measured)
- Date: 2026-12-30
- Issue: #209 (AUD-08)
- Feeds: #356, #357 and #358 (the Microphone module), which changed what the microphone publishes, where the DJ hears it, and what takes it off air
- Builds on: ADR 0003, ADR 0009

## Context

The Microphone module needs an input device that stays open, a choice of its channel, push-to-talk that doesn't cost the first syllable, and a second way out so that the DJ can hear it. The module and its window came after this (#356, #357 and #358), and changed a few things that are in here too.

## Decision

### Push-to-talk only moves a gain

The device records for as long as the window is there and the module is on. So the first syllable is already in the graph when the button goes down, and the sign of the system that the app listens stays on. The gain goes up and down over 10 ms, like every other gain. When the module is off or the window goes, the device closes.

Each Microphone window of the layout is a microphone with a device of its own. A device is open once in the app, so two windows can't share one.

### What takes it off air

Talking is a turn: of the button in the window, of a lock, or of a plugin that sent `pttDown` or `lock`. Every turn ends at its own release, and the host ends it when that release can't come any more:

| What happens                                                                    | What ends the turn                                                                                                                      |
| ------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| The button is let go of, also outside the window                                | The page, which captures the pointer                                                                                                    |
| The app loses the focus or the pointer, or the page goes out of view            | The page. A lock goes on                                                                                                                |
| The page crashes, reloads or closes                                             | The host, for every microphone, also those that a plugin holds: without the page nobody can see or stop them                            |
| A plugin stops, crashes or is turned off                                        | The host, for the turns that this plugin began and that nobody took over                                                                |
| The device goes, or the system keeps it from the app                            | The engine, after a second at most                                                                                                      |
| The window closes, its module is turned off, or the user goes to another layout | The host, with the microphone itself. At a switch it goes silent at the start, and doesn't fade out with the songs over the next second |
| The user hides the windows of the module                                        | The host, for every microphone, also those that a plugin holds: no window shows any more that they are on                               |
| The app quits                                                                   | The host, before the first step of the quit. The streams go on until the encoders stop, and that can be seconds later                   |

None of them is undone by itself. A microphone that is back, in whatever way, is off air.

The question before a layout switch on air or during a recording names the microphones that someone talks on, and comes for a microphone alone too.

Turning the module off while someone talks asks first too, with the same names, also when nothing streams or records. A plugin can still put a microphone on air while its window is hidden.

### Two ports

| Port      | What it gives                                           | Connected by itself to |
| --------- | ------------------------------------------------------- | ---------------------- |
| `out`     | the microphone after the button                         | the master             |
| `monitor` | the microphone before the button, with `selfMonitor` on | one Local Output       |

That Local Output is the first one of the layout, until the user picks another in the settings of the microphone. One that he picked and closed gets no replacement, and then he doesn't hear himself: the next one could be a loudspeaker beside the open microphone. The sound goes straight to that output, so not through the limiter of the app's monitor. With `selfMonitorOnlyOnAir` on, `monitor` is silent off air too.

Both are connections in the routing of the layout, so the user can lead them elsewhere. There is one limit to that: `monitor` has sound before the button is down, and no such sound ever gets on air. On air is the master, and whatever an encoder has as its own input (#239). This holds for every routing, for every way from one to the next, and with an engine that stalls (`crates/broadcast/src/wiring.rs`):

- A connection from `monitor` that leads on air, over whatever nodes and buses, is silent.
- An encoder can't have `monitor` itself as its input, and neither the monitor of the app.
- A node that this sound went into, straight or through others, counts as full of it for as long as it is there, also when the connection or the microphone is long gone. A delay holds on to it for seconds. When such a node gets led on air, or an encoder takes it as its input, it starts over empty.
- When a new connection would lead that sound on air over an old one that still fades out, it waits until that one is gone. An encoder that gets such an input hears the master until then. If the engine stalls and nothing fades out, the monitor starts over empty too.

A new microphone starts off air. One that loses its device goes off air after a second at most, so it never comes back on air by itself. Whether it is on air isn't stored.

### Its device

Finding, opening and closing goes as for the Local Outputs: on a thread for each audio host, outside every lock (`crates/broadcast/src/microphones.rs`). They are other threads than those of the outputs, so a microphone that hangs holds up no speaker. Nothing waits for them, except a quit, for a second at most together with the outputs.

A device can stand still for a moment, as on a busy computer. The microphone stays as it was for a second, on air or not, and the button and the lock work meanwhile. After that the device counts as gone.

A device that is gone is looked for after 1 s, and then after twice as long every time, up to 10 s. When it is in the list of devices again it is looked for at once, and it comes back off air. Another one never takes its place by itself: that could be a microphone in another room. A microphone on the default device takes the one that is the default then.

A microphone is never the clock of the engine when the clock is on Auto.

### Its buffer

The callback takes 64 to 256 frames, whatever the outputs take. The host decides in the end: `bufferFrames` in the store says what it became. On PipeWire the smallest buffer of all the streams that belong together counts for all of them, so there the outputs get smaller callbacks too.

## In the store

`streamline:microphone@1`, under the id of the window, which plugins use too. [Its page](../plugins/interfaces.md#streamlinemicrophone1) has the fields and the commands. The live field `level` has the microphone at its gain, whether it is on air or not.

The settings are those of the window, in the layout: `deviceId` (`null` is the default device), `channels` (`[0]` for one channel on both sides, `[0, 1]` for a stereo pair), `bufferFrames`, `gainDb` (up to 24, and `null` is silence), `selfMonitor`, `selfMonitorOnlyOnAir` and `monitorOutput` (the id of a Local Output window, and `null` is the first one).

## Measured

### Delay

On a PipeWire of its own without hardware, with a square wave as the microphone and the headphones as the clock. In ms, from the sample in the callback of the microphone:

| Buffer     | To the stream, median | highest of 200 | To the headphones |
| ---------- | --------------------- | -------------- | ----------------- |
| 64 frames  | 14                    | 18             | 34                |
| 128 frames | 16                    | 18             | 38                |
| 256 frames | 19                    | 21             | 46                |

"To the stream" is until the encoders can read it. "To the headphones" is what `pw-record` has of the output next to the microphone. Converters and drivers of real hardware come on top. In simulated time, without the buffers of a sound server, it is 11, 13 and 15 ms, and 31, 32 and 35 ms (`a_smaller_buffer_brings_the_microphone_sooner`).

Most of it isn't the buffer: a reserve of at least 256 frames, the block of the engine, 2 ms of the limiter and the 1024 frames in front of the output. These were measured while `monitor` still went through the limiter of the app's monitor.

### Cost

In a release build a microphone at 48 kHz costs 13 µs for each block of 5333 µs: 12.2 µs for its resampler and 0.8 µs for its three gains and its meter. At 44.1 kHz it is 14 µs.

## Consequences

- Threads: at most one for each audio host that has something to do for a microphone, and one more for a host that is asked for its default device.
- The DJ doesn't hear himself through a node that an encoder has as its input, just as he doesn't through the master. A connection from `monitor` to the app's monitor still works.
- The fades of a change take a block longer than before, so that the limiter of the monitor is empty when they are over.
- A new kind of node that holds sound falls under the rule by itself. A bus that holds some doesn't: it has to be empty when the fades are over, and start over when the engine stalls, as the monitor does.

## Not measured

- Real microphones, Windows and macOS. That a system denies the microphone was only tested with a made-up error.
