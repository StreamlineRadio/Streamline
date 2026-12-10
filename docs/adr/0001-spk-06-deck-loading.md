# ADR 0001: Decks stream from disk (SPK-06)

Status: accepted, pending the real HDD and network share runs (see the end)
Date: 2026-12-10
Issue: #126

## Context

The plan (3.7) leaves open how a deck loads a song:

- (a) streaming: open the file, probe it, decode the first X ms, set `isReady`. A read-ahead thread keeps a ~10 s ring full behind playback.
- (b) streaming plus warm-next: as (a), and the queue pre-reads the next song so its load is warm.
- (c) full preload: decode the whole song into memory.

Targets at p95: time to first audio (TTFA) 50 ms or less on SSD and 150 ms or less on HDD or a network share, seeks 100 ms or less, 0 xruns, 8 MB or less per deck. MED-03 (warm next) and QUE-05 (warm-next trigger) depend on the answer.

## How I measured

The bench is in `spikes/spk-06-deck-load` (see its README). It implements (a) with Symphonia 0.6.1 and libopus (through `symphonia-adapter-libopus` 0.3), with X = 100 ms and a 10 s ring. It measures (c) next to it, and warm loads (file already in the OS cache) as the best case for (b).

Files: 10 generated songs of 240 s each, one per case (MP3 CBR, CBR with a 1 MB cover, VBR with and without a Xing TOC, AAC in M4A with `moov` first and last, FLAC, Vorbis, Opus, WAV). The generator is `fixtures/audio/generate.sh`.

Storage:

- SSD: a Samsung 870 EVO (SATA), ext4 on LUKS and LVM. Cold loads evict the file from the page cache first. Other agents were compiling on the machine during the run (load average 3 to 8 on 16 threads), so these numbers are pessimistic.
- HDD, NAS and wifi: simulated (`src/simdisk.rs`). HDD is 15 ms per seek, 100 MB/s, 128 KB read-ahead. NAS adds 1 ms per request on gigabit. Wifi is 5 ms per request at 20 MB/s. All readers share one queue.

Each profile also runs loads and seeks during a library scan (2 tag readers plus 4 threads decoding whole files, at nice 10), once unthrottled and once with the scan yielding (background reads wait while a deck loads or seeks, and run one at a time). Then 3 decks play in real time on a 48 kHz, 256-frame engine clock with loads and seeks during a scan, counting xruns.

The full report is `spikes/spk-06-deck-load/results/ssd-and-simulated.md`. It is the SSD section of `run2.md` plus the HDD section of `run3-hdd.md`, and both raw runs are in the same folder. The HDD section of `run2.md` was measured before cached reads stopped waiting in the simulated disk queue, so it reads worse (cold TTFA 54 ms, seek 115 ms, 802 ms for a load during an unthrottled scan, 66 ms yielding, 0 xruns). The conclusions are the same, and the tables here use `run3-hdd.md`. The real HDD is still unmeasured: both HDD sections are simulated.

## Results

Worst file at p95, in ms:

| storage | TTFA cold | TTFA warm | seek (per-format mode) | TTFA in scan, unthrottled / yielding | playback load / seek in scan, unthrottled / yielding | xruns |
|---|---:|---:|---:|---:|---:|---:|
| SSD | 5.2 | 1.7 | 26.3 | 9.7 / 17.3 | 126 / 37, 14 / 24 | 0 |
| HDD (sim) | 49.9 | 1.4 | 114.9 (FLAC) | 354 / 65 | 350 / 680, 59 / 97 | 0 |
| NAS (sim) | TODO | TODO | TODO | TODO | TODO | TODO |
| wifi (sim) | TODO | TODO | TODO | TODO | TODO | TODO |

The seek column uses accurate mode except for MP3, where the bench seeks coarse. Accurate MP3 seeks were at most 20.4 ms on the SSD and 70.9 ms on the simulated HDD.

Memory per deck: streaming peaks at 3.9 to 5.5 MB (the 10 s ring is 3.8 MB of it). A full preload is 81 to 88 MB of PCM per 4-minute song and takes 100 to 480 ms on the SSD (Opus is the slowest).

Other findings:

- Cold loads cost about one disk read. On the simulated HDD that is one 15 ms seek plus transfer, so 32 to 50 ms. `moov` at the end of an M4A adds a second seek (48 ms), and so does Vorbis (50 ms). A 1 MB cover in an MP3 adds its transfer time (44 ms).
- An unthrottled scan is what breaks the targets, not the format. On the simulated HDD it pushes TTFA to 230 to 354 ms and seeks to 800 ms. With the scan yielding, every load stays under 65 ms.
- Seeks on the simulated HDD: Symphonia bisects FLAC without a SEEKTABLE (115 ms), Opus (85 ms) and Vorbis (69 ms). ffmpeg doesn't write a FLAC SEEKTABLE; the `flac` tool does, so most real FLAC files seek in one read.
- MP3 accurate seeks parse every frame header from the start of the file (or from the current position when seeking forward). That is 6 to 11 ms on the SSD and 43 to 71 ms on the simulated HDD.
- MP3 coarse seeks guess a byte offset from the average bitrate and ignore the Xing TOC. On CBR that lands one frame off (26 ms). On VBR the reported position is off by up to 6 s with a TOC and 42 s without one (where the duration itself is a guess). The first 2 to 5 frames after a coarse seek also decode wrong, because they reference bit-reservoir data before the seek point.
- No xruns in any run. The 10 s ring is never close to empty once a deck plays.

## Decision

Option (a): decks stream. A deck is ready after 100 ms of decoded audio and keeps a 10 s ring.

For MED-01 and MED-02:

1. Every format seeks in accurate mode, MP3 included. Coarse MP3 seeks are faster on paper but land seconds off on VBR files and start with broken frames. Accurate MP3 seeks stayed under 100 ms on the SSD and the simulated HDD.
2. Background I/O yields to decks. While a deck loads or seeks, scan and analysis reads wait, and background reads run one at a time. Without this a scan breaks every target on an HDD. This belongs in the background pool (CORE-13b) and the scanner, not in the deck.
3. FLAC files without a SEEKTABLE may miss the seek target on slow disks (115 ms on the simulated HDD). Accept it for the MVP; MED-06 could store seek points from the analysis pass later.

MED-03 (warm next) and QUE-05 (warm-next trigger): close them. A cold load already meets the target on the SSD and the simulated HDD, and warm-next only helps loads the queue knows about in advance. Those are exactly the loads the transition planner already starts early: it loads B at `A.cue_out - fadeMs - leadMs` with a lead of at least 3 s, which is 20 to 60 times a cold load. Preload-N is out too: (c) costs 80 MB or more per song against an 8 MB budget.

## Consequences

- Memory stays at about 4 to 6 MB per deck.
- `isReady` can arrive late on a slow disk; the deck shows `isBuffering` (edge case in 3.11).
- MP3 seeks read the file from the start on a backward seek. On a slow share that could pass 100 ms for long MP3s. If the real share run shows that, MED-02 can keep a frame index from the read-ahead.
- The scanner and the analysis pass get slower while decks load. In the bench, loads were back to back, so the yielding scan did a fraction of the work; in real use loads are seconds apart.

## Known limits of the bench

A review of the bench found these. None of them changes the decision, but they move some numbers:

- Playback load and seek times start when the deck thread picks up the command, not when it was sent, and read-ahead doesn't check for commands while it fills the ring. Playback latencies can read low.
- The simulated disk charges a whole chunk before the first byte comes back. Linux returns the first pages sooner, so simulated cold loads read up to about 5 ms high on hdd and nas and about 26 ms high on wifi.
- After an accurate seek, the deck counts decoded frames from the seek point. Symphonia's Vorbis decoder drops the first packet after a reset, so Vorbis seeks land up to 23 ms late.
- `mp3-vbr-notoc` gets a guessed duration that is too long, so accurate seeks to 70 to 90% of it fail and its seek column only holds the nearer seeks.
- A decode error during read-ahead counts as the end of the file.

## Still open

- NAS and wifi simulation numbers: TODO, the run was cut off by the session limit. Rerun with `cargo run --release -- bench --dir <generated set> --profiles nas,wifi`.
- A real run on an HDD and on a network share, by the user. The command is in `spikes/spk-06-deck-load/README.md`. If either misses 150 ms at p95 with a yielding scan, reopen MED-03.
