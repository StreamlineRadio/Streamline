# Bad audio fixtures

Files the deck has to refuse without panicking or hanging (MED-07). Each one is a cut or damaged copy of a file one folder up, or a tiny encode of a sine, so nothing recorded goes in. `generate.sh` makes them.

| file                    | what it is                                                                | reason (`LoadError`) |
| ----------------------- | ------------------------------------------------------------------------- | -------------------- |
| `empty.mp3`             | 0 bytes                                                                   | `Empty`              |
| `not-audio.mp3`         | a line of text                                                            | `Unsupported`        |
| `truncated-in-tag.mp3`  | the first 1000 bytes of `mp3-cbr-art.mp3`, cut inside its cover           | `Truncated`          |
| `truncated.flac`        | the first 200 bytes of `flac.flac`, cut inside the metadata               | `Truncated`          |
| `truncated.ogg`         | the first 40 bytes of `vorbis.ogg`, cut inside the first page             | `Truncated`          |
| `truncated.opus`        | the first 40 bytes of `opus.opus`, cut inside the first page              | `Truncated`          |
| `truncated.m4a`         | the first 4096 bytes of `aac-moov-end.m4a`, which lost its index          | `Unsupported`        |
| `zero-channels.wav`     | the first 100 bytes of `wav.wav`, with 0 channels in the header           | `Corrupt`            |
| `zero-sample-rate.flac` | the first 100 bytes of `flac.flac`, with a sample rate of 0 in the header | `Corrupt`            |
| `adpcm.wav`             | 0.1 s of ADPCM in a WAV, a codec the decoder doesn't have                 | `UnsupportedCodec`   |
| `alac.m4a`              | 0.1 s of ALAC in an M4A, a codec the decoder doesn't have                 | `UnsupportedCodec`   |
| `opus-5.1.opus`         | 0.1 s of Opus with 6 channels, which the decoder doesn't take             | `UnsupportedCodec`   |

`mp3-named-flac.flac` is the first 6000 bytes of `mp3-cbr.mp3` under the wrong extension. It plays, because the deck goes by what is in a file, not by its extension. It ends after 0.2 s, where its Info frame still says 3 s.

An M4A without its `moov` atom is `Unsupported`, not `Truncated`: the probe can't tell it from any other file.

To rebuild the files, run `./generate.sh` from this directory. It needs ffmpeg with the adpcm_ms, alac and libopus encoders; set `FFMPEG` to use a specific binary.
