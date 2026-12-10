# SPK-06 deck-load bench: ssd

10 files in `target/bench-media`. Ready after 100 ms of audio. 30 cold loads per file and profile. 16 CPU threads, 4 analysis threads in the scan load.

Load average at the start: 2.91 5.13 7.97.

## Memory per deck and full preload

Streaming: heap peak for load, a full 10 s ring, a seek and a refill. Preload: the whole song decoded to f32, cold from this disk.

| file | file MB | length s | streaming peak MB | preload PCM MB | preload time ms |
|---|---:|---:|---:|---:|---:|
| aac-faststart.m4a | 5.7 | 240 | 4.29 | 80.8 | 178 |
| aac-moov-end.m4a | 5.7 | 240 | 3.98 | 80.8 | 198 |
| flac.flac | 12.7 | 240 | 3.91 | 80.7 | 197 |
| mp3-cbr-art.mp3 | 6.5 | 240 | 5.19 | 80.7 | 272 |
| mp3-cbr.mp3 | 5.5 | 240 | 3.87 | 80.7 | 261 |
| mp3-vbr-notoc.mp3 | 2.8 | 240 | 3.87 | 80.8 | 156 |
| mp3-vbr-xing.mp3 | 2.8 | 240 | 3.87 | 80.7 | 156 |
| opus.opus | 3.5 | 240 | 4.01 | 87.9 | 479 |
| vorbis.ogg | 1.9 | 240 | 5.46 | 80.7 | 148 |
| wav.wav | 40.4 | 240 | 3.85 | 80.7 | 99 |

## Profile: ssd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding scan.

| file | TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate | TTFA in scan | seek in scan |
|---|---:|---:|---:|---:|---:|---:|---:|
| aac-faststart.m4a | 1.0 / 1.1 / 1.3 | 0.7 | 0.4 | 0.4 | 0.5 | 6.3 / 1.6 | 2.1 / 1.0 |
| aac-moov-end.m4a | 1.3 / 1.5 / 2.3 | 1.0 | 0.5 | 0.4 | 0.5 | 7.2 / 1.5 | 2.5 / 0.8 |
| flac.flac | 0.4 / 0.6 / 0.8 | 0.3 | 0.1 | 3.0 | 3.1 | 2.2 / 1.8 | 12.9 / 2.5 |
| mp3-cbr-art.mp3 | 4.1 / 5.2 / 6.4 | 3.9 | 0.5 | 26.3 | 20.4 | 9.7 / 17.3 | 2.9 / 1.6 |
| mp3-cbr.mp3 | 0.8 / 1.2 / 4.7 | 0.7 | 0.2 | 16.0 | 10.9 | 5.0 / 2.5 | 2.1 / 0.9 |
| mp3-vbr-notoc.mp3 | 0.4 / 2.1 / 4.4 | 0.3 | 0.1 | 14.4 | 6.7 | 2.7 / 0.5 | 2.4 / 1.0 |
| mp3-vbr-xing.mp3 | 0.4 / 1.0 / 2.2 | 0.3 | 0.1 | 14.8 | 10.2 | 3.2 / 0.9 | 1.8 / 1.0 |
| opus.opus | 1.6 / 2.3 / 2.5 | 1.2 | 0.5 | 9.6 | 3.7 | 7.8 / 2.0 | 10.6 / 3.3 |
| vorbis.ogg | 2.4 / 5.0 / 7.0 | 1.1 | 1.7 | 3.1 | 3.3 | 7.7 / 2.7 | 24.7 / 2.6 |
| wav.wav | 0.6 / 0.8 / 0.9 | 0.3 | 0.1 | 0.9 | 0.9 | 3.6 / 0.6 | 3.9 / 1.1 |

Coarse MP3 seeks, worst distance between the reported and the real position, and how many MP3 frames right after the seek decode wrong: mp3-cbr-art.mp3 0.03 s, up to 2 bad frames, mp3-cbr.mp3 0.03 s, up to 2 bad frames, mp3-vbr-notoc.mp3 42.27 s, up to 4 bad frames, mp3-vbr-xing.mp3 5.96 s, up to 5 bad frames.

Scan throughput while measuring: unthrottled 781 tag reads and 19 full decodes, yielding 50 and 4.

Real-time playback, 3 decks, loads and seeks during a scan. Cut off: loads or seeks still running when the round ended.

| scan | xruns | late engine blocks | blocks | load p95 ms | seek p95 ms | cut off | scan files |
|---|---:|---:|---:|---:|---:|---:|---:|
| Unthrottled | 0 | 0 | 9000 | 126.1 | 37.3 | 0 | 28312 |
| Yield | 0 | 0 | 9001 | 13.6 | 23.7 | 0 | 23421 |

Against the targets: worst cold TTFA p95 5.2 ms (target 50 ms, pass); worst seek p95 with the per-format mode 26.3 ms (target 100 ms, pass); worst TTFA p95 during a scan 9.7 ms unthrottled (pass), 17.3 ms yielding (pass); xruns 0 (pass).

The hdd section below is from a second run, after a fix to the disk simulation (cached reads no longer wait in the disk queue).

## Profile: hdd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding scan.

| file | TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate | TTFA in scan | seek in scan |
|---|---:|---:|---:|---:|---:|---:|---:|
| aac-faststart.m4a | 32.1 / 32.2 / 32.3 | 31.8 | 0.4 | 16.5 | 16.5 | 229.1 / 48.4 | 114.9 / 32.8 |
| aac-moov-end.m4a | 48.4 / 48.5 / 48.6 | 48.2 | 0.4 | 17.8 | 17.9 | 352.3 / 64.7 | 114.9 / 32.5 |
| flac.flac | 32.8 / 32.8 / 32.8 | 32.7 | 0.1 | 114.8 | 114.9 | 229.5 / 32.8 | 803.7 / 116.4 |
| mp3-cbr-art.mp3 | 43.7 / 43.9 / 43.9 | 43.5 | 0.4 | 17.9 | 70.6 | 354.1 / 60.1 | 229.8 / 34.2 |
| mp3-cbr.mp3 | 32.9 / 32.9 / 32.9 | 32.7 | 0.2 | 17.8 | 70.8 | 229.6 / 49.1 | 229.8 / 34.3 |
| mp3-vbr-notoc.mp3 | 31.8 / 31.8 / 31.8 | 31.7 | 0.1 | 17.8 | 46.0 | 237.3 / 31.8 | 115.1 / 33.0 |
| mp3-vbr-xing.mp3 | 31.8 / 31.8 / 31.9 | 31.7 | 0.1 | 17.8 | 43.1 | 228.8 / 31.9 | 114.9 / 33.0 |
| opus.opus | 33.0 / 33.1 / 33.1 | 32.6 | 0.5 | 85.1 | 85.1 | 229.9 / 33.1 | 687.9 / 84.9 |
| vorbis.ogg | 49.7 / 49.9 / 51.2 | 48.5 | 1.4 | 68.6 | 68.7 | 344.9 / 50.0 | 573.4 / 67.9 |
| wav.wav | 32.8 / 32.8 / 32.9 | 32.8 | 0.1 | 17.8 | 17.8 | 228.6 / 32.8 | 114.8 / 33.0 |

Scan throughput while measuring: unthrottled 612 tag reads and 37 full decodes, yielding 52 and 4.

Real-time playback, 3 decks, loads and seeks during a scan. Cut off: loads or seeks still running when the round ended.

| scan | xruns | late engine blocks | blocks | load p95 ms | seek p95 ms | cut off | scan files |
|---|---:|---:|---:|---:|---:|---:|---:|
| Unthrottled | 0 | 0 | 9000 | 349.8 | 680.4 | 0 | 492 |
| Yield | 0 | 0 | 9000 | 59.4 | 96.7 | 0 | 1193 |

Against the targets: worst cold TTFA p95 49.9 ms (target 150 ms, pass); worst seek p95 with the per-format mode 114.9 ms (target 100 ms, FAIL); worst TTFA p95 during a scan 354.1 ms unthrottled (FAIL), 64.7 ms yielding (pass); xruns 0 (pass).

Load average at the end: 2.34 2.90 5.08.

## Failures

- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
