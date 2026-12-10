# SPK-06 deck-load bench: ssd

3 files in `target/bench-media-long`. Ready after 100 ms of audio. 10 cold loads per file and profile. 16 CPU threads, 4 analysis threads in the scan load.

Load average at the start: 14.96 11.41 7.54.

## Memory per deck and full preload

Streaming: heap peak for load, a full 10 s ring, a seek and a refill. Preload: the whole song decoded to f32, cold from this disk.

| file | file MB | length s | streaming peak MB | preload PCM MB | preload time ms |
|---|---:|---:|---:|---:|---:|
| mp3-cbr.mp3 | 82.4 | 3600 | 4.20 | 1211.2 | 3888 |
| mp3-vbr-notoc.mp3 | 41.6 | 3600 | 3.88 | 1211.3 | 2843 |
| mp3-vbr-xing.mp3 | 41.6 | 3600 | 3.88 | 1211.2 | 2561 |

## Profile: ssd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding / yielding one at a time. Seeks in a scan are accurate.

| file | TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate | TTFA in scan | seek in scan |
|---|---:|---:|---:|---:|---:|---:|---:|
| mp3-cbr.mp3 | 0.7 / 1.1 / 1.1 | 0.5 | 0.3 | 26.5 | 215.9 | 2.4 / 1.4 / 3.9 | 358.7 / 127.6 / 534.9 |
| mp3-vbr-notoc.mp3 | 0.5 / 0.6 / 0.6 | 0.4 | 0.1 | 24.7 | 106.2 | 1.8 / 0.9 / 0.5 | 685.1 / 83.3 / 100.9 |
| mp3-vbr-xing.mp3 | 0.7 / 0.9 / 0.9 | 0.6 | 0.2 | 13.1 | 296.4 | 1.8 / 1.8 / 1.0 | 192.6 / 62.2 / 61.6 |

Coarse MP3 seeks, worst distance between the reported and the real position, and how many MP3 frames right after the seek decode wrong: mp3-cbr.mp3 3199.97 s, up to 6 bad frames, mp3-vbr-notoc.mp3 3924.38 s, up to 5 bad frames, mp3-vbr-xing.mp3 3199.95 s, up to 5 bad frames.

Scan throughput while measuring, tag reads and full decodes: unthrottled 2205 and 7, yielding 112 and 4, yielding one at a time 63 and 4.

Against the targets: worst cold TTFA p95 1.1 ms (target 50 ms, pass); worst accurate seek p95 (cue points) 296.4 ms (target 100 ms, FAIL); worst coarse MP3 seek p95 (scrubbing) 26.5 ms (pass); worst TTFA p95 during a scan 2.4 ms unthrottled (pass), 1.8 ms yielding (pass), 3.9 ms yielding one at a time (pass); xruns 0 (pass).

## Profile: hdd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding / yielding one at a time. Seeks in a scan are accurate.

| file | TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate | TTFA in scan | seek in scan |
|---|---:|---:|---:|---:|---:|---:|---:|
| mp3-cbr.mp3 | 31.9 / 32.0 / 32.0 | 31.7 | 0.2 | 16.6 | 857.6 | 228.9 / 79.7 / 48.4 | 57049.0 / 804.0 / 723.9 |
| mp3-vbr-notoc.mp3 | 31.7 / 31.8 / 31.8 | 31.6 | 0.1 | 16.6 | 474.3 | 228.3 / 31.7 / 32.5 | 35193.1 / 548.1 / 458.1 |
| mp3-vbr-xing.mp3 | 31.7 / 32.4 / 32.4 | 31.6 | 0.1 | 16.5 | 435.1 | 229.5 / 31.7 / 31.7 | 28878.4 / 469.7 / 383.7 |

Scan throughput while measuring, tag reads and full decodes: unthrottled 4250 and 40, yielding 18 and 4, yielding one at a time 7 and 4.

Against the targets: worst cold TTFA p95 32.4 ms (target 150 ms, pass); worst accurate seek p95 (cue points) 857.6 ms (target 100 ms, FAIL); worst coarse MP3 seek p95 (scrubbing) 16.6 ms (pass); worst TTFA p95 during a scan 229.5 ms unthrottled (FAIL), 79.7 ms yielding (pass), 48.4 ms yielding one at a time (pass); xruns 0 (pass).

Load average at the end: 5.91 6.47 6.78.

## Failures

- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
