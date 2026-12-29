# Silence fixtures

Files with known silence before and after the audio, for the silence-trim cues (MED-09). `generate.sh` makes them from a synthesized signal. Nothing recorded goes in.

| file          | cue in | cue out | what's in it                                                                                             |
| ------------- | ------ | ------- | -------------------------------------------------------------------------------------------------------- |
| `edges.flac`  | 500 ms | 2500 ms | 0.5 s of digital silence, 2 s of a chord with two 50 ms dropouts, then 0.75 s of a 1 kHz hum at -60 dBFS |
| `edges.mp3`   | 500 ms | 2500 ms | the same as MP3 CBR 192 kbps with a LAME tag, so a gapless decoder trims the encoder delay               |
| `silent.flac` | 0 ms   | 3000 ms | 3 s of digital silence                                                                                   |
| `gap.aac`     | 0 ms   | the end | 2 s of the chord, 20 s of digital silence and 2 s of the chord, as raw AAC at 64 kbps                    |

The dropouts are shorter than 100 ms, so silence-trim ignores them. The hum is below the -50 dBFS threshold, so it counts as silence. Everything is 44.1 kHz stereo, but `gap.aac` is mono.

A raw AAC file doesn't say how long it is. Symphonia guesses about 9 s for `gap.aac`, because the packets with silence in them are so small.

The cues of the FLAC and MP3 files are also in `SILENCE_FIXTURES` in `crates/dev-inspect/src/fixtures.rs`, and a test there decodes each file and checks them to within 1 ms. A test in `crates/media/src/analysis.rs` checks that the analysis pass finds those of all the files.

To rebuild the files, run `./generate.sh` from this directory. It needs ffmpeg with libmp3lame; set `FFMPEG` to use a specific binary.
