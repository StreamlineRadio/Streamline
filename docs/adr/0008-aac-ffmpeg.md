# ADR 0008: the FFmpeg that encodes AAC (SPK-07, CI-08)

- Status: accepted
- Date: 2026-12-30
- Issues: #131 (SPK-07) and #146 (CI-08)
- Feeds: #243 (the AAC encoder), #379 (the bundle) and #381 (the licenses)

## Context

AAC is the only format that Streamline encodes with FFmpeg, as a program of its own next to the app. The builds that others offer have hundreds of parts that we don't need, and are often GPL. So we build our own, for every platform, with only AAC in it. It may only have parts that we can pass on.

## Decision

### The release

FFmpeg 9.1 of 2026-11-20, the newest stable release. `compile.sh` has its SHA-256, and checks the signature against the release key of FFmpeg, which is in the repo. When one of the two is wrong the build stops. 9.1 also has a better AAC encoder than the releases before it, see Measurements.

### The options

`--disable-everything` turns off every encoder, decoder, format, protocol and filter. These go back on:

| Option                                                  | Why                                                                                                 |
| ------------------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| `--enable-encoder=aac`                                  | FFmpeg's own AAC encoder                                                                            |
| `--enable-demuxer=pcm_f32le --enable-decoder=pcm_f32le` | The samples as the engine has them, 32-bit float                                                    |
| `--enable-filter=aresample`                             | The encoder wants the channels apart. This is the only part of FFmpeg that does it                  |
| `--enable-muxer=adts`                                   | What Icecast and Shoutcast take                                                                     |
| `--enable-protocol=pipe`                                | stdin and stdout. There is no `file` and no network, so the sound can only come in and go out there |

- `--disable-autodetect` keeps out every library that happens to be on the computer that builds. It leaves iconv on when the C library has it, so there is a `--disable-iconv` too. `--disable-network`, `--disable-avdevice`, `--disable-swscale` and `--disable-doc` take out the rest.
- The `ffmpeg` program itself always takes 12 small filters with it, such as `crop` and `trim`. They can't be turned off, and are LGPL.
- On Apple silicon, `--disable-armv8 --disable-arm-crc --disable-pmull` leave out `libavutil/aarch64/crc.S`. That file is under the GPL, and FFmpeg 9.1 compiles it into an LGPL build without a word: `LICENSE.md` doesn't have it in the list of GPL files. The third check below found it in the first run on a Mac. It computes checksums that AAC doesn't use, and the AAC that comes out is the same without it.
- `--disable-x86asm` leaves out the assembler code that needs nasm. That costs a quarter more processor time, 1.6% of a core in place of 1.3%. In return no platform needs nasm, and all three are built with the same options.

### What it can still write

FFmpeg writes a log file when `FFREPORT` is in the environment (`FFREPORT=file=/any/path`), and with the option `-report`. That code doesn't go through the protocols, so leaving out `file` doesn't stop it. There is no option of configure that leaves it out, and I don't want to change the source for it. The app picks the options, so what is left is the environment. The app has to start the program with an empty one, and `check.ts` does that too.

### How it is linked

- Linux: in a Debian 12 container. It needs glibc 2.35 or newer and no other library. I ran it on Debian 12, Ubuntu 24.04 and Ubuntu 26.04, and the same input gave the same bytes.
- Windows: in the same container, with mingw-w64. It is static and only uses DLLs that are part of Windows. That makes it quick to build, and a developer on Linux can build it too. CI runs it on Windows.
- macOS: on a Mac, once for Apple silicon (macOS 11 and newer) and once for Intel (10.13 and newer, the oldest that Tauri supports), and one file with both. It only needs the system library.
- The build stops when a program needs a library that isn't on its list.
- The same source gives the same file, on Linux and on Windows. I built both twice and compared the SHA-256.

### The license

`streamline-ffmpeg` is under the LGPL, version 2.1 or later. Four checks look at that, and each of them stops the build or the workflow:

1. What FFmpeg writes in `config.h` has to be "LGPL version 2.1 or later". That refuses `--enable-gpl`, `--enable-version3` and `--enable-nonfree`.
2. Every part that is on in `config.h` and `config_components.h` has to be in `allowed-parts.txt`. That is needed, because with only `--enable-libfdk-aac` or `--enable-decklink` FFmpeg calls the result "LGPL version 2.1 or later", and both are in its own list of non-free libraries. A list of what isn't allowed would miss the next one.
3. No file that was compiled may be under the GPL. This reads the files themselves, so it doesn't depend on what FFmpeg says.
4. `check.ts` asks the program that was built. The options that `-buildconf` prints have to be exactly ours, `-L` has to be the LGPL, and the lists of encoders, decoders, formats and protocols may only have what we use.

`compile.test.sh` makes a real build for each refusal of the first three, and for a wrong checksum, a wrong key, a wrong signature and an unknown library. CI runs it with every change. The tests of `check.ts` have what real GPL, version 3 and non-free builds print. I also ran it on those builds themselves, and on one with the real libfdk_aac.

What the license asks when we pass on the program, and what we do:

- The text of the license goes with it. It is in `streamline-ffmpeg-<target>.txt`, which goes in the app.
- The complete source code can be downloaded at the same place as the program, with the scripts that build it. That is `streamline-ffmpeg-9.1-source.tar.gz`, on the page of every release.
- Changes have to be marked. There are none.

A few files of FFmpeg have terms of their own that ask to be repeated, and so does the mingw-w64 runtime in the Windows program. The build puts those in the same text. It looks for them in the files that were compiled, so an update can't leave one out.

### The workflow

`ffmpeg.yml` runs when `tools/ffmpeg` or the workflow changes, by hand, and when another workflow calls it. `rust.yml` calls it for every pull request, for the AAC tests, so the required checks `Rust (Linux)` and `Rust (Windows)` wait for the Linux and the Windows program. The programs are in a cache, with a key of the files that they are built from. When the cache is empty and ffmpeg.org is down, there is no source code to build: both checks fail, and no pull request can merge until the site is back and the failed jobs have run again. Linux takes a minute, macOS two, and Windows with its check and the refusals are done within three. macOS has a job of its own that nothing waits for, because a Mac runner can take long to come free. Once GitHub had none at all for 15 minutes and stopped the job.

## Measurements

Linux, a laptop with an Intel Core i7 of the 13th generation. The music is two of the songs that `fixtures/music` generates, 92 seconds each.

### Speed, delay and size

| Bitrate  | Times real time | With nasm |
| -------- | --------------- | --------- |
| 64 kbps  | 70 to 87        | 91 to 107 |
| 128 kbps | 61 to 74        | 77 to 90  |
| 192 kbps | 56 to 66        | 69 to 79  |

- It uses 6 MB of memory.
- On the runners of GitHub it goes at 37 to 46 times real time on Linux, at 26 to 37 times on Windows and at 77 to 97 times on Apple silicon, with generated sound. The program for Intel Macs goes at 46 to 53 times there, through Rosetta. The first bytes come after 82 to 89 ms on all of them.
- With sound that comes in at the pace of a broadcast, the first bytes come after 81 to 88 ms. After that the encoder is 52 ms behind on average and 95 ms at most. It holds nothing back: each frame of 21 ms is written on its own.
- `-aac_coder twoloop`, the default of older releases, takes 2.6 times as long as the default of 9.1.

| Program                                        | Size    |
| ---------------------------------------------- | ------- |
| `streamline-ffmpeg-x86_64-unknown-linux-gnu`   | 2.1 MB  |
| `streamline-ffmpeg-x86_64-pc-windows-msvc.exe` | 2.1 MB  |
| `streamline-ffmpeg-aarch64-apple-darwin`       | 2.0 MB  |
| `streamline-ffmpeg-x86_64-apple-darwin`        | 1.9 MB  |
| `streamline-ffmpeg-universal-apple-darwin`     | 3.9 MB  |
| `streamline-ffmpeg-9.1-source.tar.gz`          | 12.6 MB |

### Sound

The stream is valid ADTS, and has as many frames as the input has, plus one in front. The noise is what the encoder adds, compared with the sound itself. Higher is better. This isn't a listening test.

| Song and bitrate | 9.1: noise below the sound | 8.0.1: noise below the sound | 9.1: real bitrate | 8.0.1: real bitrate |
| ---------------- | -------------------------- | ---------------------------- | ----------------- | ------------------- |
| Pop, 64 kbps     | 22 dB                      | 16 dB                        | 67 kbps           | 67 kbps             |
| Pop, 128 kbps    | 34 dB                      | 25 dB                        | 130 kbps          | 138 kbps            |
| Pop, 192 kbps    | 40 dB                      | 31 dB                        | 194 kbps          | 205 kbps            |
| Jazz, 64 kbps    | 17 dB                      | 15 dB                        | 67 kbps           | 67 kbps             |
| Jazz, 128 kbps   | 29 dB                      | 24 dB                        | 131 kbps          | 133 kbps            |
| Jazz, 192 kbps   | 35 dB                      | 29 dB                        | 195 kbps          | 199 kbps            |

The highest tones that stay are 15 kHz at 64 kbps, 18 kHz at 128 and 19 to 20 kHz at 192.

### What the encoder can do

- AAC-LC is the only profile. I also asked for Main, SSR, LTP, HE-AAC, HE-AACv2, LD, ELD and xHE-AAC, and it refuses each of them with "Profile not supported!".
- It takes 7350, 8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200 and 96000 Hz, in mono and stereo.
- The bitrate that comes out is 2 to 3 kbps above the one that was asked for, with the ADTS headers. There is a lowest and a highest. When I ask for less or more it gives those, without an error:

| Format           | Lowest        | Highest             |
| ---------------- | ------------- | ------------------- |
| 48 kHz, stereo   | 36 to 43 kbps | 450 to 510 kbps     |
| 44.1 kHz, stereo | 34 kbps       | not hit at 384 kbps |
| 32 kHz, stereo   | 28 kbps       | 316 kbps            |
| 24 kHz, stereo   | 25 kbps       | 229 kbps            |
| 48 kHz, mono     | 21 kbps       | 253 kbps            |

- Silence takes 5 kbps, whatever bitrate was asked for. So the time that was encoded has to be counted from the frames and not from the bytes.
- NaN or infinity in the input ends the program with an error. The encoder of #243 has to take those out.

## Not chosen

- A static Linux program with musl. It would run on any Linux, but Streamline itself needs glibc and WebKitGTK anyway.
- `--enable-small`. It saves 0.6 MB and costs a third more processor time.
- MSYS2 on a Windows runner. It installs a few hundred MB for the same compiler, and nobody could make the Windows program on Linux.
- Windows and Linux on ARM. CI doesn't build the app for those either.

## Not measured

- How it sounds to people.
- The speed on real Intel Macs, and on slow computers.
