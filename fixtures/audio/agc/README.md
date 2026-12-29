# AGC fixtures

Signals with a known level, for the automatic volume control. `generate.sh` makes them from a synthesized signal. Nothing recorded goes in.

| file                             | length | what's in it                                                                                                                    |
| -------------------------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------- |
| `tone-minus-36.flac`             | 1 s    | a steady tone at -36 dBFS RMS                                                                                                   |
| `tone-minus-24.flac`             | 1 s    | the same at -24 dBFS                                                                                                            |
| `tone-minus-12.flac`             | 1 s    | the same at -12 dBFS                                                                                                            |
| `step-minus-30-to-minus-10.flac` | 2 s    | the same tone, 1 s at -30 dBFS and then 1 s at -10 dBFS                                                                         |
| `speech.flac`                    | 4 s    | two bursts like speech at -21 dBFS, from 0 to 1.5 s and from 2.25 to 3.25 s, with a hum of 100 Hz at -60 dBFS between and after |

The levels are RMS over one channel. Both channels are the same, so it is also the level of the two together. A sine at full scale is at -3 dBFS.

The gain takes seconds to settle, so the tests repeat the files. The tone is 500 Hz, which fits a whole number of times in a second, and `speech.flac` ends in a gap: none of them clicks when it starts over.

Everything is 48 kHz stereo, 16 bits. `crates/audio/tests/agc.rs` checks the levels.

To rebuild the files, run `./generate.sh` from this directory. It needs ffmpeg; set `FFMPEG` to use a specific binary.
