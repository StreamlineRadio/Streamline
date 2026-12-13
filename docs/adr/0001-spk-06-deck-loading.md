# ADR 0001: Decks stream from disk (SPK-06)

- Status: accepted, pending a real HDD run and a real network share run (see the end)
- Date: 2026-12-11
- Issue: #126 (SPK-06)
- Spike: [`spikes/spk-06-deck-load`](../../spikes/spk-06-deck-load)
- Feeds: MED-01, MED-02, MED-06, MED-03, QUE-05

## Context

The plan (3.7) leaves open how a deck loads a song:

- (a) streaming: open the file, probe it, decode the first X ms, set `isReady`. A read-ahead thread keeps a ~10 s ring full behind playback.
- (b) streaming plus warm-next: as (a), and the queue pre-reads the next song so its load is warm.
- (c) full preload: decode the whole song into memory.

Targets at p95: time to first audio (TTFA) 50 ms or less on SSD and 150 ms or less on HDD or a network share, seeks 100 ms or less, 0 xruns, 8 MB or less per deck. MED-03 (warm next) and QUE-05 (warm-next trigger) depend on the answer.

## How I measured

The bench is in `spikes/spk-06-deck-load` (see its README). It implements (a) with Symphonia 0.6.1 and libopus (through `symphonia-adapter-libopus` 0.3), with X = 100 ms and a 10 s ring. It measures (c) next to it, and warm loads (file already in the OS cache) as the best case for (b).

Files: 10 generated songs of 240 s each, one per case (MP3 CBR, CBR with a 1 MB cover, VBR with and without a Xing TOC, AAC in M4A with `moov` first and last, FLAC, Vorbis, Opus, WAV). Three one-hour MP3s (CBR, VBR with a TOC, VBR without) show how MP3 seeks scale with length. The generator is `fixtures/audio/generate.sh`.

Storage:

- SATA SSD: ext4 on LUKS and LVM. Cold loads evict the file from the page cache first. The machine has 16 threads and was shared with other work, and the scan load itself keeps it busy (load average 13 to 29 around the main run), so the numbers are pessimistic.
- HDD: simulated (`src/simdisk.rs`), 15 ms per seek, 100 MB/s, 128 KB read-ahead, one queue for all readers. This is not a real HDD. The NAS and wifi profiles of the simulation were not run.

Each profile also runs loads and seeks during a library scan (2 tag readers plus 4 threads decoding whole files, at nice 10), three ways:

- unthrottled
- yielding: background reads don't start while a deck loads or seeks
- yielding one at a time: the same, and also one background read at a time, always

Then 3 decks play in real time on a 48 kHz, 256-frame engine clock with loads and exact seeks during each kind of scan, counting xruns. `scan-cost` measures what each kind of scan costs the scan itself when no deck loads or seeks: 3 rounds of 10 s per kind, with 2 and with 16 tag readers.

The reports are in `spikes/spk-06-deck-load/results/`: `ssd-and-simulated.md` (the main run), `long-mp3.md` (one-hour MP3s) and `scan-cost.md`.

## Results

Worst file at p95, in ms, 4-minute files:

| storage         | TTFA cold | TTFA warm |   exact seek | coarse seek (MP3) |
| --------------- | --------: | --------: | -----------: | ----------------: |
| SATA SSD        |       4.0 |       1.4 |         11.7 |               1.8 |
| HDD (simulated) |      50.0 |       1.6 | 115.3 (FLAC) |              17.9 |

During a library scan, worst file at p95, in ms. The playback columns are 3 decks playing in real time. The last two columns are what the scan itself manages with 2 tag readers and no deck active:

| storage         | scan                    |  TTFA | exact seek | playback load / seek | tag reads/s | full decodes/s |
| --------------- | ----------------------- | ----: | ---------: | -------------------: | ----------: | -------------: |
| SATA SSD        | unthrottled             |  10.3 |       25.7 |          18.1 / 17.9 |         697 |            4.0 |
| SATA SSD        | yielding                |   5.0 |       10.8 |          16.9 / 30.1 |         764 |            4.4 |
| SATA SSD        | yielding, one at a time |   4.4 |       10.8 |          10.3 / 10.5 |         283 |            1.6 |
| HDD (simulated) | unthrottled             | 374.8 |       4107 |         341.9 / 2662 |        10.4 |            1.4 |
| HDD (simulated) | yielding                |  68.4 |      211.8 |        147.4 / 180.4 |        10.3 |            1.4 |
| HDD (simulated) | yielding, one at a time |  53.1 |      119.4 |         54.9 / 127.8 |        25.3 |            0.5 |

No xruns in any run, with any kind of scan.

Memory per deck: streaming peaks at 3.9 to 5.5 MB (the 10 s ring is 3.8 MB of it). A full preload is 81 to 88 MB of PCM per 4-minute song and takes 107 to 518 ms on the SSD (Opus is the slowest). A one-hour MP3 preloads to 1.2 GB.

Other findings:

- Cold loads cost about one disk read. On the simulated HDD that is one 15 ms seek plus transfer, so 32 to 33 ms for most files. `moov` at the end of an M4A adds a second seek (48.5 ms), and so does Vorbis (50 ms). A 1 MB cover in an MP3 adds its transfer time (43.7 ms). On the SSD every cold load is 0.3 to 4.0 ms.
- An unthrottled scan is what breaks the targets, not the format. On the simulated HDD it pushes TTFA to 239 to 375 ms and exact seeks to 0.1 to 4.1 s. With the scan yielding, TTFA stays at or under 68.4 ms.
- Yielding doesn't empty the queue. Reads that started before the deck asked still run, and on the simulated HDD a seek in a scan takes 120 to 212 ms yielding against 42 to 119 ms one at a time. That fits six background reads of about 16 ms each ahead of the deck's read. This is the one number where the yield rule alone misses the 100 ms seek target.
- Seeks on the simulated HDD: Symphonia bisects FLAC without a SEEKTABLE (115 ms), Opus (89 ms) and Vorbis (71 ms). ffmpeg doesn't write a FLAC SEEKTABLE; the `flac` tool does, so most real FLAC files seek in one read.
- Exact MP3 seeks parse every frame header from the start of the file (or from the current position when seeking forward). On a 4-minute file that is 6 to 12 ms on the SSD and 43 to 74 ms on the simulated HDD.
- Coarse MP3 seeks guess a byte offset from the average bitrate and ignore the Xing TOC. They take 0.7 to 1.8 ms on the SSD and 18 ms on the simulated HDD, but on CBR the position lands one frame off (0.03 s), on VBR with a TOC up to 6.0 s off, and on VBR without one up to 42 s off (where the duration itself is a guess). The first 2 to 5 frames after a coarse seek also decode wrong, because they reference bit-reservoir data before the seek point.
- Exact MP3 seeks grow with the file. On the one-hour MP3s they take 78 to 145 ms on the SSD (the 82 MB CBR file is the slowest) and 435 to 840 ms on the simulated HDD, against 0.4 to 4.7 ms and 16.5 ms for coarse seeks. A cue point in a long MP3 can miss the 100 ms target even on the SSD. Loads stay fast on those files (0.6 ms cold on the SSD, 32 ms on the simulated HDD).
- A scan with no deck active runs as fast yielding as unthrottled (SSD: 764 against 697 tag reads/s, 4.4 against 4.0 decodes/s). Running one background read at a time costs the SSD scan 60% of that. On the simulated HDD one at a time reads tags faster (25 against 10 per second, because the head moves less) and decodes slower (0.5 against 1.4 per second). With 16 tag readers the SSD numbers are the same shape (1085 against 431 tag reads/s, 3.5 against 0.8 decodes/s).
- The engine thread woke more than one block late 0 to 65 times in about 9000 blocks, with no pattern across the three kinds of scan and no deck running dry.

## Decision

Option (a): decks stream. A deck is ready after 100 ms of decoded audio and keeps a 10 s ring.

For MED-01 and MED-02:

1. Two kinds of seek. A cue point jump is an exact seek in every format, MP3 included: the deck has to land on the cue. Scrubbing (dragging the seek bar) uses coarse seeks, which are cheap but can land far off on MP3. Exact MP3 seeks stayed under 100 ms on 4-minute files on both the SATA SSD (12 ms) and the simulated HDD (74 ms). A coarse seek is never the way to reach a position the user keeps.
2. Background I/O yields to decks, and that is all it does. While a deck loads or seeks, scan and analysis reads don't start. Reads already running finish, and nothing is serialized when no deck is busy. Always running one background read at a time cut the SSD scan to 40% of its speed with no deck active, and the yield rule alone kept TTFA under target on both storage types. This belongs in the background pool (CORE-13b) and the scanner, not in the deck.
3. FLAC files without a SEEKTABLE may miss the seek target on slow disks (115 ms on the simulated HDD). Accept it for the MVP; MED-06 could store seek points from the analysis pass later.

MED-03 (warm next) and QUE-05 (warm-next trigger): close them. A cold load already meets the target on the SSD and the simulated HDD, and warm-next only helps loads the queue knows about in advance. Those are exactly the loads the transition planner already starts early: it loads B at `A.cue_out - fadeMs - leadMs` with a lead of at least 3 s, which is 20 to 60 times a cold load. Preload-N is out too: (c) costs 80 MB or more per song against an 8 MB budget.

## Consequences

- MED-01 (#218) built option (a) in `crates/media/src/deck.rs`. `crates/media/tests/memory.rs` fails a deck that peaks above 8 MB.
- MED-03 (#223) and QUE-05 (#351) were closed as not planned on 2026-12-13, with a pointer to this ADR.
- Memory stays at about 4 to 6 MB per deck.
- `isReady` can arrive late on a slow disk; the deck shows `isBuffering` (edge case in 3.11).
- Exact MP3 seeks read the file from the start on a backward seek, so on one-hour files they pass 100 ms (78 to 145 ms on the SSD, 435 to 840 ms on the simulated HDD). If real libraries hold long MP3s (mixes, recorded shows) and the real share or HDD run confirms it, MED-02 can keep a frame index from the read-ahead and seek from that.
- MED-02 measured it and keeps no frame index. In a release build on the SATA SSD, exact seeks in the one-hour MP3s take 1.5 to 15 ms with the file in the page cache. With the file dropped from the cache before every seek they take 16 to 145 ms forward and 4 to 120 ms backward, and the 82 MB CBR file is the slowest. An index from the read-ahead can't help a cold forward seek, because the deck hasn't read that part of the file yet. A backward seek reads pages the deck read recently, which are usually still cached. So cold deep seeks in one-hour CBR MP3s miss 100 ms. Seek points from the analysis pass (MED-06) are the fix to try if that matters.
- MED-06 tried the seek points. The analysis pass stores one point about every second for each MP3, and an exact seek starts from the last point at least 5 frames before the position instead of from the start of the file. In a 10-minute MP3 an exact seek to 500 s reads 32 KB instead of 12 MB. In the one-hour MP3s, with the file dropped from the page cache before every seek, exact seeks take 1.5 to 2.7 ms (every seek, forward and backward) where they took 2 to 36 ms before. That run was on an NVMe SSD, so the baseline was already far below the SATA numbers above, which were not measured again. The run is `exact_seeks_in_long_mp3s` in `crates/media/tests/deck.rs`. FLAC without a SEEKTABLE and the other formats get no seek points yet.
- On an HDD a seek during a scan can still wait behind the background reads already in flight (120 to 212 ms in the simulation). If the real HDD run shows the same, the fix to try is a cap on background reads in flight on slow storage, not serializing everything.
- The scanner and the analysis pass get slower while decks load. In the bench, loads were back to back, so the yielding scan did a fraction of the work; in real use loads are seconds apart.

## Known limits of the bench

A review of the bench found these. None of them changes the decision, but they move some numbers:

- Playback load and seek times start when the deck thread picks up the command, not when it was sent, and read-ahead doesn't check for commands while it fills the ring. Playback latencies can read low.
- The simulated disk charges a whole chunk before the first byte comes back. Linux returns the first pages sooner, so simulated cold loads read up to about 5 ms high on the HDD profile.
- After an accurate seek, the deck counts decoded frames from the seek point. Symphonia's Vorbis decoder drops the first packet after a reset, so Vorbis seeks land up to 23 ms late.
- `mp3-vbr-notoc` gets a guessed duration that is too long, so accurate seeks to 70 to 90% of it fail and its seek column only holds the nearer seeks.
- A decode error during read-ahead counts as the end of the file.
- SSD numbers move between runs on this shared machine, most on the one-hour files, where an exact seek reads tens of MB. A run of the same bench under a load average of 20 gave 83 to 1198 ms for exact seeks on those files. The numbers above are from a run that started at a load average of 2.5.

## Open questions

- `ReadGate` (`crates/media/src/read_gate.rs`, from MED-01 (#218) and LIB-01 (#228)) yields to decks as decision 2 says, and it also runs background reads one at a time. The LIB-01 PR (#485) calls that "the yield rule from ADR 0001", but decision 2 says the opposite: nothing is serialized while no deck is busy. In the bench, one at a time cut an SSD scan from 764 to 283 tag reads/s and from 4.4 to 1.6 full decodes/s. On the simulated HDD it read tags faster (25 against 10 per second), decoded slower (0.5 against 1.4 per second) and kept a seek in a scan at 119 ms against 212 ms. Either the gate drops the one-at-a-time rule, or this ADR changes. Not settled.
- TODO: a real run on an HDD, and on a network share, by the user. Both HDD results above are simulated. The command is in `spikes/spk-06-deck-load/README.md`. If either misses 150 ms TTFA at p95 with a yielding scan, reopen MED-03. If exact seeks during a scan miss 100 ms on the real HDD, try the cap on background reads in flight.
- The simulated NAS and wifi profiles were not run (`--profiles nas,wifi`). The real share run matters more.
