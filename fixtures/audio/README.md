# Audio fixtures

Small test files, one per format the deck has to load. `generate.sh` makes them from a synthesized signal (a slow chord, plus pink noise that switches off and on every 20 s). Nothing recorded goes in.

| file                | what it covers                                                             |
| ------------------- | -------------------------------------------------------------------------- |
| `mp3-cbr.mp3`       | MP3 CBR 192 kbps with an Info tag                                          |
| `mp3-cbr-art.mp3`   | the same with a cover in the ID3v2 tag (32 KB here, 1 MB in the bench set) |
| `mp3-vbr-xing.mp3`  | MP3 VBR (LAME V2) with a Xing header and TOC                               |
| `mp3-vbr-notoc.mp3` | MP3 VBR without a Xing header, so no TOC and no exact duration             |
| `aac-faststart.m4a` | AAC-LC 192 kbps, `moov` before the audio                                   |
| `aac-moov-end.m4a`  | AAC-LC 192 kbps, `moov` after the audio (ffmpeg's default)                 |
| `flac.flac`         | FLAC 16-bit, no SEEKTABLE (ffmpeg doesn't write one)                       |
| `vorbis.ogg`        | Ogg Vorbis q5                                                              |
| `opus.opus`         | Ogg Opus 128 kbps, 48 kHz                                                  |
| `opus-mono.opus`    | the same in mono, at 64 kbps                                               |
| `opus.m4a`          | the same in an MP4, with the pre-skip in a `dOps` box and an edit list     |
| `opus-5.1.opus`     | the same in the front pair of a 5.1 file, with tones in the other channels |
| `wav.wav`           | WAV 16-bit PCM                                                             |

Everything is 44.1 kHz stereo except Opus, which is always 48 kHz (mono in `opus-mono.opus`, 5.1 in `opus-5.1.opus`).

`bad/` holds files that can't play, for the deck's failure handling. `agc/` holds signals with a known level, for the automatic volume control. `surround/` holds Opus files with 3 to 8 channels.

The committed files are 3 s long. To rebuild them, run `./generate.sh` from this directory. It needs ffmpeg with libmp3lame, libvorbis and libopus; set `FFMPEG` to use a specific binary.

The SPK-06 bench needs song-length files, which are too big to commit. Generate them where you want to measure:

```sh
fixtures/audio/generate.sh --duration 240 --art-kb 1024 <dir>
fixtures/audio/generate.sh --duration 3600 --mp3-only <dir>
```

The second command writes only the three MP3 variants (CBR, VBR with a Xing header, VBR without), for one-hour files.
