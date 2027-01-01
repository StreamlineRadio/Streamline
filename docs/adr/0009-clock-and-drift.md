# ADR 0009: which device is the clock, and how the others keep up (AUD-24b)

- Status: accepted. The followers ran on Linux only, against a private sound server and in simulated time (see Not measured)
- Date: 2026-12-30
- Issue: #201 (AUD-24b), #202 (AUD-09b, several outputs)
- Feeds: #209 (microphone)
- Builds on: ADR 0003, #1010

## Context

The engine renders a block of 256 frames whenever its clock says so. Until now the clock was the device of the Local Output, or the timer when there was none. One device is enough for that: it takes what the engine made, at the pace at which it asks for it.

With a second device that doesn't work any more. Every sound card has a crystal of its own, and two of them easily differ by 100 ppm. That is 4.8 frames a second. After an hour the second device is 0.36 seconds behind, or it has run dry about once a minute. The same goes for a microphone.

## Decision

### Any open device or the timer can be the clock

`Settings > Audio clock` has Auto, Timer and every device that is open. It is stored as `audio.clock`: `auto`, `timer` or the id of a device.

- Auto is the device of the first Local Output in the layout that plays. When that window or its device goes, the next one is the clock, and the timer when there is none. The first one is the clock again when its device is back.
- The app looks every 100 ms which devices are open, and right away when the setting changes. While the picked device isn't there, the timer is the clock. The setting keeps the device, and the menu says that it is missing, or that it is not in use when it is plugged in and no Local Output plays on it. After a start the menu has the name from when the device was last there: the settings row `audio.deviceNames` has the name of each device by its id, also for the Local Outputs and the microphones. The list of devices can be 2 s old, so a device that was lost only counts as plugged in once a list from after that still has it.
- When the picked device comes back it is the clock again, also on air. Issue #201 asked to wait with that until the stream is off. #898 measured that the switch costs the listeners nothing, so the app doesn't wait.
- The timer takes over from a device after `max(100 ms, 3 × its last callback)` without a callback, or at once after an error. That is the watchdog of ADR 0003.

A change of the clock doesn't stop the engine. The new clock goes on at the time where the old one was, and the first thing it does is to make what the new device needs for its next callback.

### Every other device follows, with a ring and a resampler of its own

The callback of a device only copies between the device and its ring, as in ADR 0003. The render thread does the rest: for an output it resamples a block and puts it in the ring, and for an input it takes what it needs for a block. The resampler makes a little more or a little less of it, so the ring stays as full as it was.

What a device has in stock is measured as its reserve: what is in the ring when it is at its emptiest. The fill of the ring itself is of no use for this. A device that takes 1024 frames at a time makes it jump by 1024, and what you see depends on when you look. So the callback writes down when it came and how much it took, the clock writes down when the block was due, and from those two the reserve follows as if both sides had moved their sound evenly.

- The target is one block (5.3 ms). Right after the engine pushed a block that is two blocks, which is the target that the issue names.
- When a device runs dry for want of one or two blocks, its target goes up by a block, to at most 8 blocks (43 ms). It keeps that until it is opened again. A longer gap doesn't raise the target, because then the engine or the device stood still. For an input that is only known when its device calls back again, so it stays silent until then.
- When the timer is late for a few blocks, each of them has the time at which it was due. The silence that a follower plays for them is as long as they took.
- A ring has 16,384 frames. Three things have to fit in it: what the device takes at once, the 4608 frames that can wait next to that, and what the engine renders at once. The last one is as large as the callback of the clock. PipeWire takes 2048 at most, but ADR 0003 found an ALSA codec that takes 8192 at once when it gets the buffer size of the host. With such a clock there is room for a device that takes up to 3584 at once. A device that takes more is opened again with a ring of its callback plus 12,800 frames.
- What is more than 8 blocks over the target is thrown away, with a fade before and after it, and counted. That is what a device has after a stall. The resampler would need more than 20 seconds for it.
- After a gap the sound starts again with a fade-in of 5 ms. An input fades out too when it runs dry. An output can't: its callback only copies, so it stops where the ring ends.

A PI controller turns the reserve into a ratio. It looks once per block, settles in about a minute and never changes the pitch by more than 2000 ppm, which is 3.5 cents. The ratio moves in a straight line over a block, so there is no step in it.

The device that is the clock gets the blocks as they are, bit for bit. Once a device has followed, it stays on its resampler until it is opened again, also when it becomes the clock. Going back to the plain blocks would take out the 63 frames that are in the filter, and that is a click.

### Several outputs

Every Local Output window has a device, a volume and a delay of its own. They are in the settings of the window, so they are kept per window and per layout.

- A device is open once. The windows on it share the stream, and it closes when none of them is left. `Outputs` in `crates/broadcast` does that. Opening or closing one device doesn't touch the rings of the others.
- What a window plays is in the routing of the layout: the monitor, unless the user connects something else to it. The device plays the sum of its windows. Two windows that play the same thing come down to one gain, the sum of their volumes, so two at 0 dB are 6 dB louder.
- Such a sum can go over full scale, and so can a sound that hasn't been through the limiter of the master or the monitor, such as that of a single deck. A limiter at -1 dBFS then keeps it from clipping. It only takes over the first time that this can happen, and stays until another device opens. It makes that device 2 ms later. Until then it isn't in the way: at 0 dB the clock still gets the blocks bit for bit.
- The delay is for speakers in one room that play after each other: 0 to 500 ms, and 0 for a new window. It comes after everything else that the window plays, so the encoders, the meters and the other windows never get it. A window with a delay has a gain and a delay line of its own, also when another window on the device has the same delay. So a change of one window never touches what another one plays. Without a delay there is no line. Another delay fades over in 10 ms. A longer one first waits until that much sound is in the line, and until then the window plays on as before. A window that starts to play on a device is silent there for the length of its delay.
- The first window of a layout plays on the default device until the user picks one. Which window that is gets settled when the app starts with the layout or switches to it. A window that the user adds to a layout without a Local Output plays there at once too, at the volume of a new window (0 dB). Any other window starts without a device and asks for one, because the same sound twice on one device is only louder. It keeps asking when it becomes the first one: no sound starts or gets louder that nobody asked for.
- At a switch to another layout, the devices that only the old one uses close before the new ones open, so the two never count together for the limit of 8. A device that both use plays on. While the audio host has yet to say which device is the default, the old ones play on for at most 1 s, since it can be one of them.
- An audio host can hang while it finds, opens or closes a device. Each host has one thread at most for that, and so does asking for the default device of each setting of `audio.host`. They run only while there is something to do. The windows, the volumes and the other hosts never wait for them. A window shows that its device opens. An answer that comes after a newer pick or another host is dropped. A device stops making sound at once, also when closing it hangs. A host or driver that panics counts as a device that did not open: a pick gets that as its answer, a window without a device looks again later, and the host is asked again.
- A device that is gone concerns its own windows only. The playhead of the decks follows the first output that plays, with the delay of its first window.
- PipeWire keeps calling a stream whose device is gone for as long as another device plays. Such a callback plays silence and counts nothing.

### The buffer of the outputs

`audio.bufferFrames` is the size that every output device is asked for: 64, 128, 256, 512 or 1024 frames, and 256 by default (#213). A stored value that is none of these counts as 256. The blocks of the engine and of the plugins stay as they are, and so do the rings. A microphone has a size of its own (ADR 0010).

- After another pick the devices that play open again, each on the thread of its audio host. The window keeps its device, its place in the routing and its clock, so only the stream is another one.
- The new stream is built while the old one plays, so the silence is short. A device that can be open only once, as a card on ALSA, closes first. When the device doesn't open again it is missing, like one that was unplugged, and the app looks for it.
- A device that can't have the size gets the nearest one in its range. A pick that comes down to the same size for a device doesn't open it again. A device that still waits for its host stays as it is when the next pick is the size that it has.
- The host has the last word. On PipeWire all programs that play on a device share the smallest size that one of them asks for, and on Windows the period is the one of the device. So `bufferFrames` in `streamline:audio-clock@1` is what the last callback really took, and the menu names the devices that run at another size than the picked one.
- On air the app asks first, and only when the pick makes a device open again. That is also so when it undoes a pick that the host is busy with, because then the device opens once more. When that device is the clock, the timer takes over in between.

### Which resampler

rubato 5 was already in the lock file for the files on the decks. Its `Async` resampler has a ratio that may change between two calls, takes or gives a fixed number of frames, and doesn't allocate after it was made. `assert_no_alloc` is on around it in the tests.

I chose a filter of 128 taps with cubic interpolation and a Blackman2 window. It is flat up to 20 kHz. What it adds to a sine of 1, 10 or 20 kHz stays below -135 dB, at 0, 100 and 1000 ppm. The others that I tried, with the cost of a stereo block in a release build:

| Filter                     | Cost    | Delay  | Why not                   |
| -------------------------- | ------- | ------ | ------------------------- |
| 128 taps, cubic (this one) | 12.8 µs | 1.3 ms |                           |
| 64 taps, cubic             | 9 µs    | 0.7 ms | 3 to 15 dB less at 20 kHz |
| 128 taps, linear           | 7.4 µs  | 1.3 ms | adds sound at -108 dB     |
| 192 taps, cubic            | 14 µs   | 2.0 ms | more delay                |
| 256 taps, cubic            | 16.4 µs | 2.7 ms | more delay                |

A block lasts 5333 µs, so the cost is no reason to take the linear one.

### Health

`deviceUnderruns` now counts all open devices, and an input that has nothing to give too. `deviceOverruns` is new: every time that sound of or for a device was thrown away. Both show in the status bar. A device that is gone is not an underrun.

## Measured

On Ubuntu 26.04 with PipeWire 1.6.2, in a release build.

### Cost and delay

`cargo test --release -p streamline-audio --lib what_a_block_costs -- --ignored --nocapture`

| Device          | Cost per block | Part of a core | Delay of the filter |
| --------------- | -------------- | -------------- | ------------------- |
| Output          | 12.8 µs        | 0.24 %         | 1.3 ms              |
| Input, 16 kHz   | 12.3 µs        | 0.23 %         | 4.0 ms              |
| Input, 44.1 kHz | 13.0 µs        | 0.24 %         | 1.4 ms              |
| Input, 48 kHz   | 12.1 µs        | 0.23 %         | 1.3 ms              |
| Input, 96 kHz   | 17.9 µs        | 0.34 %         | 1.3 ms              |
| Input, 192 kHz  | 31.0 µs        | 0.58 %         | 1.3 ms              |

An output has its reserve on top of that, so it is 6.6 ms later than it would be as the clock. An input has a reserve too, and waits for its own burst and that of the engine.

### 30 minutes at 100 ppm

`follow_tests.rs` runs the real render code, rings, callbacks and controller on a clock of its own, so 30 minutes are over in a few seconds. Every callback comes up to 1 ms late.

The issue asks that the fill of the ring stays within 0.1 %. As said, the fill jumps with every callback, so this is about the reserve: its average over each second stays within 0.1 % of the 8192 frames that the ring had then, of its target. That is 8.2 frames, or 0.17 ms.

| Device                    | Lowest second | Highest second | Target | Allowed        |
| ------------------------- | ------------- | -------------- | ------ | -------------- |
| 100 ppm fast, 1024 frames | 249.5         | 262.9          | 256    | 247.8 to 264.2 |
| 100 ppm slow, 256 frames  | 249.6         | 262.5          | 256    | 247.8 to 264.2 |

No underrun, nothing thrown away.

### Two outputs in sync

The same simulation, 30 minutes, with a speaker that is 100 ppm fast and takes 1024 frames, and one that is 100 ppm slow and takes 256 (`two_speakers_stay_in_sync_for_30_minutes_whichever_is_the_clock`). Averages over a second:

| Clock             | Apart at the start | Apart at the end | Furthest from the start |
| ----------------- | ------------------ | ---------------- | ----------------------- |
| The first speaker | 259.7 frames       | 260.5 frames     | 14.6 frames (0.3 ms)    |
| The timer         | 2.7 frames         | 1.0 frames       | 12.0 frames (0.3 ms)    |

Without the followers they would be 17,280 frames (0.36 s) apart at the end.

The app played noise on two null sinks of a PipeWire of its own for 9 minutes, in a debug build without real-time priority. `pw-record` recorded each sink, and the time between the two comes from the correlation of a second of both. It was 9.32 ms at the start and 9.32 ms at the end, never more than 0.07 ms from that, with no underrun. The first output, which is the clock, is the one that is later. Both sinks go by the clock of the computer, so there was no drift to correct here: that part is only simulated.

### A clock that takes a lot at once

A clock of 8192 frames, for 60 simulated seconds, with three speakers and three microphones next to it (`a_clock_that_takes_a_lot_at_once_leaves_the_other_devices_whole`). Silent frames of the speakers:

| Ring                         | Speaker of 256 | Speaker of 2048 | Speaker of 8192 |
| ---------------------------- | -------------- | --------------- | --------------- |
| 8192                         | 195,775        | 757,669         | 1,303,678       |
| 16,384                       | 0              | 0               | 41,915          |
| 16,384, or callback + 12,800 | 0              | 0               | 0               |

It costs 64 KB more for each device.

### How it sounds

Everything in a 100 ms window that isn't the 997 Hz sine, in the worst window.

| Where                                | Device frames | Device speed | Worst window |
| ------------------------------------ | ------------- | ------------ | ------------ |
| Simulated, callbacks exactly on time | 256           | 0 ppm        | -127 dB      |
|                                      | 256           | 100 ppm      | -112 dB      |
|                                      | 256           | 1000 ppm     | -115 dB      |
| Simulated, callbacks up to 1 ms late | 1024          | 100 ppm      | -76 dB       |
|                                      | 2048          | -100 ppm     | -72 dB       |
|                                      | 480           | -1000 ppm    | -80 dB       |

Callbacks that come late make the controller move the pitch by some tens of ppm around the right one, slower than once a second. That is what is left in the last three rows, and not a tone next to the sine. Microphones, simulated and up to 0.5 ms late, stay between -76 and -85 dB at 16, 44.1 and 192 kHz.

### On a sound server

A PipeWire of its own, without hardware, with a null sink and a test source. Both follow an engine that runs at another speed, for a minute. The sound is what `pw-record` heard of the null sink from the 20th second on, for 30 seconds.

| Quantum | Engine    | Pitch at the sink | Worst window | Underruns | Thrown away |
| ------- | --------- | ----------------- | ------------ | --------- | ----------- |
| 1024    | 0 ppm     | -0.5 ppm          | -76 dB       | 0         | 0           |
| 1024    | 100 ppm   | 107 ppm           | -76 dB       | 0         | 0           |
| 2048    | 100 ppm   | 104 ppm           | -75 dB       | 1         | 0           |
| 256     | -100 ppm  | -109 ppm          | -74 dB       | 0         | 0           |
| 1024    | 1000 ppm  | 1047 ppm          | -75 dB       | 0         | 0           |
| 480     | -1000 ppm | -1047 ppm         | -76 dB       | 0         | 0           |

The pitch is a little too far because the controller is still settling then. The one underrun is the first callback of the device, before there is any sound: a new ring has 1024 frames of silence, and that callback asks for 2048. A device that is the clock has it too.

To run it: `real_device_follows_an_engine_of_another_speed` in `follow_tests.rs`, with the ids of two devices of such a server.

### A change of the clock

In simulated time, with speakers of 1024, 512 and 2048 frames and the timer, the clock goes from one to the other while a sine plays. The other speakers have no gap, no click and no underrun. It is the same when the clock is unplugged and comes back.

A clock that stops without a word is noticed after 100 ms by the watchdog. In that time the engine makes nothing, so the other devices are silent for about 100 ms, and fade in after it.

Two more cases have a short gap:

- An input, when the clock moves to a device that takes much more at once than the last one. The engine then wants more at once than the input has waiting. The gap is at most one burst of the new clock.
- A device that starts to follow while it has too much waiting, as after a stall.

### Another buffer size

Measured on a private PipeWire server with two null sinks, without real-time priority. The delay is from the play command of a deck to the first sound on the sink, over 60 plays per size.

| Buffer | Delay, median | Underruns in 8 s |
| ------ | ------------- | ---------------- |
| 64     | 25 ms         | 0                |
| 128    | 28 ms         | 0                |
| 256    | 36 ms         | 0                |
| 512    | 49 ms         | 0                |
| 1024   | 62 to 72 ms   | 0                |

The part that stays at the smallest sizes is mostly the 1024 frames of silence (21 ms) that a new ring starts with, and that stay in it for the device that is the clock.

A change is 21 to 64 ms of silence on the device that is the clock, and 25 to 114 ms on another one. A stream to Icecast with a tone in it had no gap, no jump and no late block while the clock went from 256 to 64, 1024 and back to 256 frames (`clock-fault.e2e.ts`).

Through PulseAudio (the one of PipeWire) a device that was asked for 64 or 128 frames took 256.

## Consequences

- Each follower is one more ring and one more resampler on the render thread. At most 8 output devices can be open, and the ninth gives an error in its window. Inputs have no limit of their own.
- The outputs come from `Engine::output_sinks`, each with a `ClockState`. A microphone comes from `Engine::inputs`: a node for the graph that is silent while its device is missing, and `InputPort::is_missing` to tell the user (ADR 0010).
- Every device that is open is in the menu by itself, through `clock_devices` and `streamline:audio-clock@1`.
- An output still has to take 48 kHz. An input can have any rate.

## Not measured

- Real sound cards, Windows and macOS, also for how long a change of the buffer is silent there. The code has no part that is different there. The bursts and the lateness of the callbacks are.
- The delay between two real speakers. It isn't aligned: two outputs differ by their reserve and by what their devices have in their own buffers. On the sound server that was 9 ms.
- Two real crystals side by side.
