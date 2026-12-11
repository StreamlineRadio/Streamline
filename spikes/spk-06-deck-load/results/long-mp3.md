# SPK-06 deck-load bench: ssd

3 files in `/home/roboroads/.cache/streamline-spk06-bench-long`. Ready after 100 ms of audio. 10 cold loads per file and profile. 16 CPU threads, 4 analysis threads in the scan load.

Load average at the start: 2.50 3.97 4.49.

## Memory per deck and full preload

Streaming: heap peak for load, a full 10 s ring, a seek and a refill. Preload: the whole song decoded to f32, cold from this disk.

| file              | file MB | length s | streaming peak MB | preload PCM MB | preload time ms |
| ----------------- | ------: | -------: | ----------------: | -------------: | --------------: |
| mp3-cbr.mp3       |    82.4 |     3600 |              4.20 |         1211.2 |            3870 |
| mp3-vbr-notoc.mp3 |    41.6 |     3600 |              3.88 |         1211.3 |            2689 |
| mp3-vbr-xing.mp3  |    41.6 |     3600 |              3.88 |         1211.2 |            2664 |

## Profile: ssd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding / yielding one at a time. Seeks in a scan are accurate.

| file              |       TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate |    TTFA in scan |          seek in scan |
| ----------------- | --------------: | --------: | --------: | ----------: | ------------: | --------------: | --------------------: |
| mp3-cbr.mp3       | 0.4 / 0.6 / 0.6 |       0.3 |       0.2 |         0.5 |         144.9 | 1.8 / 1.2 / 1.0 | 342.8 / 119.8 / 119.6 |
| mp3-vbr-notoc.mp3 | 0.3 / 0.5 / 0.5 |       0.2 |       0.1 |         4.7 |          88.7 | 2.2 / 1.4 / 0.9 |   212.8 / 77.5 / 77.2 |
| mp3-vbr-xing.mp3  | 0.4 / 0.4 / 0.4 |       0.3 |       0.1 |         0.4 |          78.3 | 4.6 / 0.4 / 0.6 |   188.0 / 64.5 / 63.8 |

Coarse MP3 seeks, worst distance between the reported and the real position, and how many MP3 frames right after the seek decode wrong: mp3-cbr.mp3 3199.97 s, up to 6 bad frames, mp3-vbr-notoc.mp3 3924.38 s, up to 5 bad frames, mp3-vbr-xing.mp3 3199.95 s, up to 5 bad frames.

Scan throughput while measuring, tag reads and full decodes: unthrottled 2252 and 7, yielding 102 and 4, yielding one at a time 61 and 4.

Against the targets: worst cold TTFA p95 0.6 ms (target 50 ms, pass); worst accurate seek p95 (cue points) 144.9 ms (target 100 ms, FAIL); worst coarse MP3 seek p95 (scrubbing) 4.7 ms (pass); worst TTFA p95 during a scan 4.6 ms unthrottled (pass), 1.4 ms yielding (pass), 1.0 ms yielding one at a time (pass); xruns 0 (pass).

## Profile: hdd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding / yielding one at a time. Seeks in a scan are accurate.

| file              |          TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate |        TTFA in scan |            seek in scan |
| ----------------- | -----------------: | --------: | --------: | ----------: | ------------: | ------------------: | ----------------------: |
| mp3-cbr.mp3       | 31.9 / 32.0 / 32.0 |      31.7 |       0.2 |        16.5 |         840.1 | 228.6 / 94.9 / 48.2 | 56847.2 / 803.6 / 718.9 |
| mp3-vbr-notoc.mp3 | 31.6 / 31.6 / 31.6 |      31.5 |       0.1 |        16.4 |         471.4 | 228.2 / 31.7 / 31.6 | 35145.8 / 542.6 / 459.5 |
| mp3-vbr-xing.mp3  | 31.6 / 31.7 / 31.7 |      31.5 |       0.2 |        16.5 |         434.8 | 228.6 / 31.7 / 31.7 | 28706.6 / 463.0 / 382.1 |

Scan throughput while measuring, tag reads and full decodes: unthrottled 4250 and 40, yielding 19 and 4, yielding one at a time 7 and 4.

Against the targets: worst cold TTFA p95 32.0 ms (target 150 ms, pass); worst accurate seek p95 (cue points) 840.1 ms (target 100 ms, FAIL); worst coarse MP3 seek p95 (scrubbing) 16.5 ms (pass); worst TTFA p95 during a scan 228.6 ms unthrottled (FAIL), 94.9 ms yielding (pass), 48.2 ms yielding one at a time (pass); xruns 0 (pass).

Load average at the end: 3.81 3.40 3.88.

## Failures

- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
