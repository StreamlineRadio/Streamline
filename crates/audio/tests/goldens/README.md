# Engine goldens

Reference renders for `tests/engine_goldens.rs`. Each file is a short 32-bit float stereo WAV at 48 kHz, written by `Rendered::write_wav`, with the samples starting after the 58-byte header.

| file                        | graph                                                                                          |
| --------------------------- | ---------------------------------------------------------------------------------------------- |
| `bus_sum.wav`               | fan-in and fan-out into a bus node, with unequal channels                                      |
| `master_level_and_mute.wav` | a tone under the ceiling through the master bus, while its level drops and it is muted         |
| `limiter_hot_tone.wav`      | a quiet tone, a hot one for 30 ms, then quiet again: attack, hold and the start of the release |
| `limiter_transients.wav`    | spikes of both polarities over a quiet tone, one just over the ceiling, two close together     |
| `master_bus_mix.wav`        | three sources in one mix, with the master level and mute changing                              |

The sources are generated in the test, never decoded, so a render does not depend on a deck's decode thread.

A render passes when every sample is within `TOLERANCE` (1e-4) of its reference. The limiter's release rate comes from `f32::exp`, and that is the one place where platforms can differ in the last bit.

After a change that is meant to alter the output, rewrite the references and look at the difference in the PR:

```sh
STREAMLINE_UPDATE_GOLDENS=1 cargo test -p streamline-audio --test engine_goldens
```

To add a graph, write a `render_*` function and a test next to the others, then run the command above to create its file.
