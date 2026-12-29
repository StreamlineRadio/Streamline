# Surround fixtures

Files of 0.25 s with more than two channels. Every channel has a tone of its own, and nothing recorded goes in.

The Opus files are for the test that the deck plays the front left and the front right (MED-01c). They have 400 Hz in the front left, 600 Hz in the front right, and higher tones in the others.

| file                            | channels in the order of the file                                                  |
| ------------------------------- | ---------------------------------------------------------------------------------- |
| `3.0.opus`                      | front left, centre, front right                                                    |
| `4.0.opus`                      | front left, front right, rear left, rear right                                     |
| `5.0.opus`                      | front left, centre, front right, rear left, rear right                             |
| `5.1.opus`, `5.1.m4a`           | the same, then LFE                                                                 |
| `6.1.opus`                      | front left, centre, front right, side left, side right, rear centre, LFE           |
| `7.1.opus`                      | front left, centre, front right, side left, side right, rear left, rear right, LFE |
| `discrete.opus`, `discrete.m4a` | four channels without a position (channel mapping family 255), each its own stream |

The front left and the front right of the `silent-front` files are silent, and the other channels aren't. They are for the test that the waveform shows only what the deck plays (MED-11).

| file                                                                   | channels in the order of the file                           |
| ---------------------------------------------------------------------- | ----------------------------------------------------------- |
| `silent-front-3.0.ogg`, `silent-front-5.1.ogg`, `silent-front-7.1.ogg` | Vorbis, in the order of the Opus files                      |
| `silent-front-4.0.flac`                                                | front left, front right, rear left, rear right              |
| `silent-front-5.1.flac`                                                | front left, front right, centre, LFE, rear left, rear right |
| `silent-front-5.1.opus`                                                | as `5.1.opus`                                               |

To rebuild the files, run `./generate.sh` from this directory. It needs ffmpeg with libopus and libvorbis; set `FFMPEG` to use a specific binary.
