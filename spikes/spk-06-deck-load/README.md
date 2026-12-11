# SPK-06 deck-load bench

Measures how fast a deck gets from "load this file" to playable audio, and what seeks, a library scan and memory look like. The result and the decision are in [ADR 0001](../../docs/adr/0001-spk-06-deck-loading.md). The reports are in `results/`: `ssd-and-simulated.md` is the main run (SATA SSD and simulated HDD), `long-mp3.md` measures one-hour MP3s, and `scan-cost.md` measures what the yield rule costs a scan. They were made with `bench --profiles disk,hdd --label ssd` and `scan-cost --profiles disk,hdd --label ssd`. The HDD is simulated: a real HDD run is still open.

The deck under test is option (a) from the issue: open the file, probe it, decode the first 100 ms, call it ready, then keep a 10 s ring filled from a read-ahead thread. Decoding is Symphonia 0.6 plus libopus through `symphonia-adapter-libopus`. Full preload (option (c)) is measured next to it for memory and load time. Warm loads (the file already in the OS cache) show what warm-next (option (b)) could gain at most.

## Run it on your own disk or share

Linux only for the cold-cache numbers: the bench drops each file from the page cache with `posix_fadvise` before a cold load. It never writes to the directory it reads.

1. Generate the song-length fixture set on the disk you want to test (needs ffmpeg with libmp3lame, libvorbis and libopus, about 90 MB):

   ```sh
   fixtures/audio/generate.sh --duration 240 --art-kb 1024 /mnt/hdd/streamline-spk06
   ```

2. Run the bench against it from this directory:

   ```sh
   cargo run --release -- bench --dir /mnt/hdd/streamline-spk06 --profiles disk --label hdd --out results-hdd.md
   ```

   For a network share, mount it and do the same with `--label nas`. A run takes about 3 minutes.

3. Send `results-hdd.md`, or paste the "Against the targets" line.

To see how MP3 seeks scale with file length, generate one-hour MP3s and run the bench on them without playback:

```sh
fixtures/audio/generate.sh --duration 3600 --mp3-only /mnt/hdd/streamline-spk06-long
cargo run --release -- bench --dir /mnt/hdd/streamline-spk06-long --profiles disk --label hdd --reps 10 --no-play --out results-long.md
```

To measure what the yield rule costs a scan when no deck is active, on the song-length set:

```sh
cargo run --release -- scan-cost --dir /mnt/hdd/streamline-spk06 --profiles disk --label hdd --out results-scan.md
```

You can also point `--dir` at a folder of your own music. The bench only reads the files. The coarse MP3 seek error is only meaningful on the generated set.

A NAS keeps recently read files in its own RAM, and the bench can't evict that. For a cold run on a share, generate a fresh set right before the run on a NAS that has been idle, or reboot the NAS first.

## What it does

`deck-load-bench bench --dir <DIR>` runs these steps for every audio file in `DIR`:

- Memory: heap peak (counted by a global allocator) for a streaming deck that loads, fills its 10 s ring, seeks and refills. Then the size and time of a full decode into memory.
- Per profile: 30 cold loads and 30 warm loads per file, 27 cold seeks per file in coarse mode (what scrubbing would use) and in accurate mode (what a cue point uses), loads and accurate seeks while a library scan runs, and real-time playback with 3 decks during a scan, counting xruns. The scan runs three ways: unthrottled, yielding (background reads don't start while a deck loads or seeks), and yielding one at a time (the same, plus one background read at a time, always).

Profiles:

- `disk`: the disk `DIR` is on. Cold means evicted from the page cache.
- `hdd`, `nas`, `wifi`: simulated storage on top of cached files (`src/simdisk.rs`). Each read pays per 128 or 512 KB chunk: a seek when the head isn't right behind it, a request overhead and transfer time. All readers share one queue, so a scan delays a deck the way it would on one spindle or one link.

| profile |  seek | per request | throughput |  chunk |
| ------- | ----: | ----------: | ---------: | -----: |
| hdd     | 15 ms |           0 |   100 MB/s | 128 KB |
| nas     | 12 ms |        1 ms |   100 MB/s | 512 KB |
| wifi    | 12 ms |        5 ms |    20 MB/s | 512 KB |

The scan load is 2 threads reading the first 64 KB and last 32 KB of each file (tag reads) and a quarter of the CPU threads decoding whole files (the analysis pass), all at nice 10. On `disk` they read with `O_DIRECT`, so they hit the disk every time and don't evict the deck's pages.

The playback test runs a timer-clocked engine at 48 kHz with 256-frame blocks. Each deck has a 10 s `rtrb` ring. A playing deck that can't fill a block counts one xrun.

## Tests

```sh
cargo test
```

The tests load, seek and play the committed fixtures in `fixtures/audio/`.
