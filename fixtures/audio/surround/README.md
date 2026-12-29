# Surround Opus fixtures

Opus files of 0.25 s with more than two channels, to test that the deck plays the front left and the front right (MED-01c). Every channel has a tone of its own: 400 Hz in the front left, 600 Hz in the front right, and higher ones in the others. Nothing recorded goes in.

| file                            | channels in the order of the file                                                  |
| ------------------------------- | ---------------------------------------------------------------------------------- |
| `3.0.opus`                      | front left, centre, front right                                                    |
| `4.0.opus`                      | front left, front right, rear left, rear right                                     |
| `5.0.opus`                      | front left, centre, front right, rear left, rear right                             |
| `5.1.opus`, `5.1.m4a`           | the same, then LFE                                                                 |
| `6.1.opus`                      | front left, centre, front right, side left, side right, rear centre, LFE           |
| `7.1.opus`                      | front left, centre, front right, side left, side right, rear left, rear right, LFE |
| `discrete.opus`, `discrete.m4a` | four channels without a position (channel mapping family 255), each its own stream |

To rebuild the files, run `./generate.sh` from this directory. It needs ffmpeg with libopus; set `FFMPEG` to use a specific binary.
