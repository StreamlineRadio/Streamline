# ADR 0009: which device is the clock, and how the others keep up (AUD-24b)

- Status: accepted. The followers ran on Linux only, against a private sound server and in simulated time (see Not measured)
- Date: 2026-12-30
- Issue: #201 (AUD-24b)
- Feeds: #202 (more outputs), #209 (microphone)
- Builds on: ADR 0003, #1010

## Context

The engine renders a block of 256 frames whenever its clock says so. Until now the clock was the device of the Local Output, or the timer when there was none. One device is enough for that: it takes what the engine made, at the pace at which it asks for it.

With a second device that doesn't work any more. Every sound card has a crystal of its own, and two of them easily differ by 100 ppm. That is 4.8 frames a second. After an hour the second device is 0.36 seconds behind, or it has run dry about once a minute. The same goes for a microphone.

## Decision

### Any open device or the timer can be the clock

`Settings > Audio clock` has Auto, Timer and every device that is open. It is stored as `audio.clock`: `auto`, `timer` or the id of a device.

- Auto is what it was: the device of the Local Output, and the timer while that one is gone.
- The app looks every 100 ms which devices are open, and right away when the setting changes. While the picked device isn't there, the timer is the clock. The setting keeps the device, and the menu says that it is missing.
- When the picked device comes back it is the clock again, also on air. Issue #201 asked to wait with that until the stream is off. #898 measured that the switch costs the listeners nothing, so the app doesn't wait.
- The timer takes over from a device after `max(100 ms, 3 × its last callback)` without a callback, or at once after an error. That is the watchdog of ADR 0003.

A change of the clock doesn't stop the engine. The new clock goes on at the time where the old one was, and the first thing it does is to make what the new device needs for its next callback.

### Every other device follows, with a ring and a resampler of its own

The callback of a device only copies between the device and its ring, as in ADR 0003. The render thread does the rest: for an output it resamples a block and puts it in the ring, and for an input it takes what it needs for a block. The resampler makes a little more or a little less of it, so the ring stays as full as it was.

What a device has in stock is measured as its reserve: what is in the ring when it is at its emptiest. The fill of the ring itself is of no use for this. A device that takes 1024 frames at a time makes it jump by 1024, and what you see depends on when you look. So the callback writes down when it came and how much it took, the clock writes down when the block was due, and from those two the reserve follows as if both sides had moved their sound evenly.

- The target is one block (5.3 ms). Right after the engine pushed a block that is two blocks, which is the target that the issue names.
- When a device runs dry for want of one or two blocks, its target goes up by a block, to at most 8 blocks (43 ms). It keeps that until it is opened again. A longer gap doesn't raise the target, because then the engine or the device stood still. For an input that is only known when its device calls back again, so it stays silent until then.
- When the timer is late for a few blocks, each of them has the time at which it was due. The silence that a follower plays for them is as long as they took.
- A ring has 8192 frames. That is enough for a device that takes up to 3584 at once, and PipeWire takes 2048 at most. ADR 0003 found an ALSA codec that takes 8192 at once when it gets the buffer size of the host. Such a device is opened again with a ring of its callback plus 4608 frames, which is the most that can wait next to it.
- What is more than 8 blocks over the target is thrown away, with a fade before and after it, and counted. That is what a device has after a stall. The resampler would need more than 20 seconds for it.
- After a gap the sound starts again with a fade-in of 5 ms. An input fades out too when it runs dry. An output can't: its callback only copies, so it stops where the ring ends.

A PI controller turns the reserve into a ratio. It looks once per block, settles in about a minute and never changes the pitch by more than 2000 ppm, which is 3.5 cents. The ratio moves in a straight line over a block, so there is no step in it.

The device that is the clock gets the blocks as they are, bit for bit. Once a device has followed, it stays on its resampler until it is opened again, also when it becomes the clock. Going back to the plain blocks would take out the 63 frames that are in the filter, and that is a click.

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

The issue asks that the fill of the ring stays within 0.1 %. As said, the fill jumps with every callback, so this is about the reserve: its average over each second stays within 0.1 % of the ring, which has 8192 frames, of its target. That is 8.2 frames, or 0.17 ms.

| Device                    | Lowest second | Highest second | Target | Allowed        |
| ------------------------- | ------------- | -------------- | ------ | -------------- |
| 100 ppm fast, 1024 frames | 249.5         | 262.9          | 256    | 247.8 to 264.2 |
| 100 ppm slow, 256 frames  | 249.6         | 262.5          | 256    | 247.8 to 264.2 |

No underrun, nothing thrown away.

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

## Consequences

- Each follower is one more ring and one more resampler on the render thread. At most 8 outputs can be open. Inputs have no limit of their own.
- #202 gets its outputs from `Engine::output_sink`, each with a `ClockState`. #209 gets a microphone from `Engine::input`: a node for the graph that is silent while its device is missing, and `InputPort::is_missing` to tell the user.
- Every device that is open is in the menu by itself, through `clock_devices` and `streamline:audio-clock@1`.
- An output still has to take 48 kHz. An input can have any rate.
- A clock that takes 8192 frames at once makes the engine render that much at once. That doesn't fit in the ring of an ordinary device next to it, so that one has a gap at every callback of the clock. Up to 4096 it does fit, in the simulation. The way out is another clock, or a larger ring for every device, which costs 64 KB for each output.

## Not measured

- Real sound cards, Windows and macOS. The code has no part that is different there. The bursts and the lateness of the callbacks are.
- The delay between two real speakers. It isn't aligned: two outputs can differ by their reserve and by what their devices have in their own buffers.
