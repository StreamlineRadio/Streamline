# The FFmpeg that Streamline ships

Streamline encodes AAC with `streamline-ffmpeg`. That is FFmpeg 9.1 with everything turned off except what this needs: 32-bit float samples come in on stdin, and AAC-LC in ADTS goes out on stdout. It has no libfdk_aac, no GPL parts and no network, and the sound can only go through stdin and stdout. [ADR 0008](../../docs/adr/0008-aac-ffmpeg.md) has the reasons and the measurements.

| File                | What it does                                                                                 |
| ------------------- | -------------------------------------------------------------------------------------------- |
| `build.sh`          | Builds for one platform. Start here                                                          |
| `compile.sh`        | The version, the checksum and the options. Downloads, checks and compiles                    |
| `Dockerfile`        | Debian 12 with the compilers for Linux and Windows                                           |
| `ffmpeg-devel.asc`  | The public key that FFmpeg signs its releases with                                           |
| `third-party.txt`   | The start of the text about FFmpeg that ships with the app                                   |
| `allowed-parts.txt` | Every part of FFmpeg that may be on. The build refuses any other                             |
| `check.ts`          | Checks a program that was built: the license, the sound that comes out, the speed, the delay |
| `program.ts`        | What `check.ts` allows, and how it reads the answers of the program and the ADTS             |
| `compile.test.sh`   | Checks that the build refuses what it has to refuse                                          |

## Build it

```bash
tools/ffmpeg/build.sh            # for this computer, into target/ffmpeg
tools/ffmpeg/build.sh windows    # or linux, macos, source
node tools/ffmpeg/check.ts target/ffmpeg/streamline-ffmpeg-x86_64-unknown-linux-gnu
```

Linux and Windows are built in a Debian 12 container, so you need Docker. It takes about 40 seconds the first time and 15 after that. macOS is built on a Mac with the Xcode command line tools. On Windows, or without Docker, take the program from the last run of the [FFmpeg workflow](../../.github/workflows/ffmpeg.yml):

```bash
gh run list --workflow ffmpeg.yml --branch main
gh run download <run id> --name streamline-ffmpeg-windows --dir target/ffmpeg
```

The app takes the program that is next to it, under the name `streamline-ffmpeg`. A debug build that has none there takes the one in `target/ffmpeg`. It never takes one from the PATH.

The tests of the AAC encoder that need the real program skip when it isn't in `target/ffmpeg`. With `STREAMLINE_FFMPEG=required` they fail instead, and CI sets that on Linux and Windows.

## What comes out

| Artifact of the workflow    | Files                                                                                                                                            |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| `streamline-ffmpeg-linux`   | `streamline-ffmpeg-x86_64-unknown-linux-gnu`                                                                                                     |
| `streamline-ffmpeg-windows` | `streamline-ffmpeg-x86_64-pc-windows-msvc.exe`                                                                                                   |
| `streamline-ffmpeg-macos`   | `streamline-ffmpeg-aarch64-apple-darwin`, `streamline-ffmpeg-x86_64-apple-darwin`, and both in one as `streamline-ffmpeg-universal-apple-darwin` |
| `streamline-ffmpeg-source`  | `streamline-ffmpeg-9.1-source.tar.gz`                                                                                                            |

Next to each file is its SHA-256 in `<file>.sha256`. Next to each program is `streamline-ffmpeg-<target>.txt`, the text about its license.

- The names are what Tauri wants for `externalBin`: the name, a dash and the target.
- The name isn't `ffmpeg`, because a .deb puts the program in `/usr/bin`, where the FFmpeg of the system already is.
- An artifact loses the right to run on Linux and macOS. `chmod +x` gives it back.

## Use it from the app

```
streamline-ffmpeg -hide_banner -nostdin -loglevel error -probesize 32 \
  -f f32le -ar 48000 -ac 2 -i pipe:0 -c:a aac -b:a 128k -f adts pipe:1
```

- A frame of 1024 samples comes out as soon as FFmpeg has the samples for it. Every frame is written at once.
- The encoder puts one frame in front. The sound is 1024 samples later than what went in.
- Close stdin to stop. The last frames come out, and the program ends with 0.
- Start it with an empty environment, or at least without `FFREPORT`. With `FFREPORT=file=/any/path` it writes a log file there, and nothing in the build can turn that off. `-report` does the same, so don't use that option.
- NaN or infinity in the samples ends the program with an error. Replace them before you send them.
- `-probesize 32` makes no difference for this FFmpeg. A full FFmpeg 8.0.1 gave nothing until I closed stdin after 4 seconds without it, so keep it for people who use their own FFmpeg.
- The only profile is AAC-LC. HE-AAC (AAC+) isn't in FFmpeg's own encoder.

## What we ship for the LGPL

The license is LGPL 2.1 or later. `streamline-ffmpeg` is a program of its own and isn't linked to Streamline. With it we ship:

- `streamline-ffmpeg-<target>.txt`, in the app. It has the text of the license, the options it was built with, that we changed nothing, where the source code is, and the terms of the few files that have their own.
- `streamline-ffmpeg-9.1-source.tar.gz`, at the same place as the downloads of Streamline, so on the page of every release. It has the archive as FFmpeg published it and these scripts, and `build.sh` in it builds without a download.

There are no changes of our own to FFmpeg. If there ever are, they go in the archive as a patch, and `third-party.txt` has to say so.

## Update FFmpeg

1. Look up the newest stable release on <https://ffmpeg.org/download.html>.
2. Put its number in `version` in `compile.sh`, and the SHA-256 of `ffmpeg-<version>.tar.xz` in `source_sha256`. The build checks the signature too, so a wrong file can't get in with its own checksum.
3. When the build says that a part isn't in `allowed-parts.txt`, find out what it is and what its license is. Only add it when we need it and it is LGPL 2.1 or something freer. A new option also goes in `OPTIONS` in `program.ts`.
4. Change `9.1` in this file and in ADR 0008. The other texts take the number from `compile.sh`.
5. Run `build.sh`, `check.ts` and `compile.test.sh`.

The key is on the same page of FFmpeg. Its fingerprint is `FCF9 86EA 15E6 E293 A564 4F10 B432 2F04 D676 58D8`, and `compile.sh` has it in `signing_key`. It is from 2011. If a release has another key, find out why before you change it here.

To take a newer Debian 12, change the digest in `Dockerfile`: `docker buildx imagetools inspect debian:12-slim` shows the newest one.

## In CI

The workflow runs when something here changes, by hand, and when another workflow calls it. The programs are cached until one of the files that they are built from changes, or until nobody used the cache for 7 days.

The Rust workflow calls it for every pull request, because the AAC tests run the real programs. So the required checks `Rust (Linux)` and `Rust (Windows)` wait for it. With the cache that takes seconds. When the cache is empty it builds the programs, and then it needs the source code from ffmpeg.org. If that site is down, the job fails after a few tries, the Rust tests are skipped and both checks fail. No pull request can merge then, until the site is back and the failed jobs have run again.

```yaml
jobs:
  ffmpeg:
    uses: ./.github/workflows/ffmpeg.yml
  bundle:
    needs: ffmpeg
    steps:
      - uses: actions/download-artifact@<sha>
        with:
          pattern: streamline-ffmpeg-*
          merge-multiple: true
          path: target/ffmpeg
```

A Linux job that only needs the Linux program can also run `tools/ffmpeg/build.sh linux`, with a cache on the same files.
