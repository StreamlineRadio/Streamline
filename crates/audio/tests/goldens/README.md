# Engine goldens

Reference renders for `tests/engine_goldens.rs`. Each file is a short 32-bit float stereo WAV at 48 kHz, written by `Rendered::write_wav`, with the samples starting after the 58-byte header.

| file                          | graph                                                                                          |
| ----------------------------- | ---------------------------------------------------------------------------------------------- |
| `bus_sum.wav`                 | fan-in and fan-out into a bus node, with unequal channels                                      |
| `master_level_and_mute.wav`   | a tone under the ceiling through the master bus, while its level drops and it is muted         |
| `limiter_hot_tone.wav`        | a quiet tone, a hot one for 30 ms, then quiet again: attack, hold and the start of the release |
| `limiter_transients.wav`      | spikes of both polarities over a quiet tone, one just over the ceiling, two close together     |
| `master_bus_mix.wav`          | three sources in one mix, with the master level and mute changing                              |
| `gain_steps.wav`              | a tone through a gain node: down 12 dB, to silence, then up 6 dB                               |
| `gain_change_during_ramp.wav` | the same tone, while the gain turns around twice in the middle of a ramp                       |
| `utility_bus.wav`             | three tones, each through a gain node, into a bus with a meter behind it                       |
| `crossfader_linear.wav`       | two tones into a crossfader, with a 60 ms ramp from A to B that starts inside a block          |
| `crossfader_equal_power.wav`  | the same ramp along the equal-power curve                                                      |
| `crossfader_cut.wav`          | the same ramp along the cut curve, which goes over in 10 ms from the middle on                 |
| `crossfader_changes.wav`      | the same tones: to B, back to A during that, another curve, then a ramp that is late           |
| `ducker.wav`                  | a tone that goes down for a sound on the sidechain: attack, hold, release, and down again      |
| `eq.wav`                      | a tone in each band of an EQ: the bands go up or down one after the other, then all back       |
| `delay.wav`                   | a short tone that a delay with feedback repeats, with a new time and no feedback on the way    |
| `agc.wav`                     | a loud tone into a fast AGC, whose window starts out empty and whose target rises on the way   |
| `pipe_late.wav`               | a tone from a pipe that runs dry, goes on with a full stock, and is finished                   |
| `pipe_changes.wav`            | a pipe that is cleared and goes on with another tone, one that takes over, and a stop          |
| `pipe_44100_mono.wav`         | 50 ms of a tone from a mono pipe at 44.1 kHz, which comes out as 2,400 frames                  |

The sources are generated in the test, never decoded, so a render does not depend on a deck's read-ahead.

A render passes when the reference has the header and the length `write_wav` gives for it, and every sample is within `TOLERANCE` (1e-4) of its reference. Platforms can differ in the last bit in five places: the limiter's release rate comes from `f32::exp`, the equal-power curve of the crossfader from `f32::sin`, the level and gain of the AGC from `f32::log10` and `f32::powf`, the depth of the Ducker and the gains of the EQ from `f32::powf`, and the frequencies of the EQ from `f64::tan`.

After a change that is meant to alter the output, rewrite the references:

```sh
STREAMLINE_UPDATE_GOLDENS=1 cargo test -p streamline-audio --test engine_goldens -- --nocapture
```

Only the value `1` turns update mode on. A PR shows no diff for a WAV file, so the run prints the largest change of a sample per file, or that the file is new, unchanged or a different length. Read it before you commit the files, and put it in the PR description.

To add a graph, write a `render_*` function and a test next to the others, then run the command above to create its file.
