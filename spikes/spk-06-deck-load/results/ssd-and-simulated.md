# SPK-06 deck-load bench: ssd

10 files in `/home/roboroads/.cache/streamline-spk06-bench`. Ready after 100 ms of audio. 30 cold loads per file and profile. 16 CPU threads, 4 analysis threads in the scan load.

Load average at the start: 28.64 19.45 10.22.

## Memory per deck and full preload

Streaming: heap peak for load, a full 10 s ring, a seek and a refill. Preload: the whole song decoded to f32, cold from this disk.

| file              | file MB | length s | streaming peak MB | preload PCM MB | preload time ms |
| ----------------- | ------: | -------: | ----------------: | -------------: | --------------: |
| aac-faststart.m4a |     5.7 |      240 |              4.29 |           80.8 |             177 |
| aac-moov-end.m4a  |     5.7 |      240 |              3.98 |           80.8 |             179 |
| flac.flac         |    12.7 |      240 |              3.91 |           80.7 |             193 |
| mp3-cbr-art.mp3   |     6.5 |      240 |              5.21 |           80.7 |             265 |
| mp3-cbr.mp3       |     5.5 |      240 |              3.88 |           80.7 |             260 |
| mp3-vbr-notoc.mp3 |     2.8 |      240 |              3.88 |           80.8 |             195 |
| mp3-vbr-xing.mp3  |     2.8 |      240 |              3.88 |           80.7 |             193 |
| opus.opus         |     3.5 |      240 |              4.01 |           87.9 |             518 |
| vorbis.ogg        |     1.9 |      240 |              5.46 |           80.7 |             168 |
| wav.wav           |    40.4 |      240 |              3.85 |           80.7 |             107 |

## Profile: ssd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding / yielding one at a time. Seeks in a scan are accurate.

| file              |       TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate |     TTFA in scan |      seek in scan |
| ----------------- | --------------: | --------: | --------: | ----------: | ------------: | ---------------: | ----------------: |
| aac-faststart.m4a | 0.9 / 1.0 / 1.1 |       0.7 |       0.4 |         0.4 |           0.4 |  4.2 / 1.9 / 1.6 |   2.7 / 1.7 / 0.7 |
| aac-moov-end.m4a  | 1.1 / 1.2 / 1.2 |       0.9 |       0.4 |         0.7 |           1.0 |  7.2 / 1.6 / 1.6 |   2.1 / 1.6 / 0.8 |
| flac.flac         | 0.3 / 0.4 / 0.4 |       0.3 |       0.1 |         5.2 |           4.5 |  2.3 / 0.4 / 0.9 |  21.4 / 3.2 / 2.7 |
| mp3-cbr-art.mp3   | 3.9 / 4.0 / 4.0 |       3.7 |       0.4 |         1.3 |          11.7 |  8.9 / 5.0 / 4.4 | 24.6 / 9.8 / 10.8 |
| mp3-cbr.mp3       | 0.8 / 0.9 / 0.9 |       0.6 |       0.2 |         1.3 |          11.2 |  4.1 / 2.8 / 1.2 | 25.7 / 10.8 / 9.3 |
| mp3-vbr-notoc.mp3 | 0.3 / 0.4 / 0.4 |       0.3 |       0.1 |         0.7 |          10.1 |  3.5 / 1.9 / 0.4 |  16.6 / 6.8 / 6.3 |
| mp3-vbr-xing.mp3  | 0.3 / 0.4 / 0.4 |       0.2 |       0.1 |         1.8 |           6.2 | 10.3 / 0.8 / 0.8 |  17.3 / 5.7 / 5.8 |
| opus.opus         | 1.4 / 1.5 / 1.8 |       1.0 |       0.5 |         3.4 |           3.3 |  6.1 / 1.5 / 2.0 |  12.9 / 3.6 / 3.0 |
| vorbis.ogg        | 2.0 / 2.2 / 2.3 |       0.8 |       1.4 |         2.8 |           2.7 |  7.6 / 2.6 / 2.7 |  13.3 / 3.5 / 2.6 |
| wav.wav           | 0.5 / 0.7 / 0.7 |       0.3 |       0.0 |         0.5 |           0.5 |  3.0 / 1.0 / 0.6 |   4.0 / 1.5 / 0.5 |

Coarse MP3 seeks, worst distance between the reported and the real position, and how many MP3 frames right after the seek decode wrong: mp3-cbr-art.mp3 0.03 s, up to 2 bad frames, mp3-cbr.mp3 0.03 s, up to 2 bad frames, mp3-vbr-notoc.mp3 42.27 s, up to 4 bad frames, mp3-vbr-xing.mp3 5.96 s, up to 5 bad frames.

Scan throughput while measuring, tag reads and full decodes: unthrottled 973 and 23, yielding 131 and 4, yielding one at a time 51 and 4.

Real-time playback, 3 decks, loads and seeks during a scan. Cut off: loads or seeks still running when the round ended.

| scan        | xruns | late engine blocks | blocks | load p95 ms | seek p95 ms | cut off | scan files |
| ----------- | ----: | -----------------: | -----: | ----------: | ----------: | ------: | ---------: |
| Unthrottled |     0 |                  7 |   9000 |        18.1 |        17.9 |       0 |      35058 |
| Yield       |     0 |                 65 |   8998 |        16.9 |        30.1 |       0 |      32080 |
| OneAtATime  |     0 |                  0 |   9000 |        10.3 |        10.5 |       0 |      27726 |

Against the targets: worst cold TTFA p95 4.0 ms (target 50 ms, pass); worst accurate seek p95 (cue points) 11.7 ms (target 100 ms, pass); worst coarse MP3 seek p95 (scrubbing) 1.8 ms (pass); worst TTFA p95 during a scan 10.3 ms unthrottled (pass), 5.0 ms yielding (pass), 4.4 ms yielding one at a time (pass); xruns 0 (pass).

## Profile: hdd

Times in ms. TTFA = time to first audio (load until ready). p50 / p95 / max for cold loads, p95 elsewhere. Seeks are cold. Scan columns: unthrottled / yielding / yielding one at a time. Seeks in a scan are accurate.

| file              |          TTFA cold | probe p50 | TTFA warm | seek coarse | seek accurate |        TTFA in scan |           seek in scan |
| ----------------- | -----------------: | --------: | --------: | ----------: | ------------: | ------------------: | ---------------------: |
| aac-faststart.m4a | 32.1 / 32.2 / 32.3 |      31.8 |       0.4 |        16.5 |          16.6 | 241.6 / 68.4 / 35.3 |   117.2 / 122.1 / 42.9 |
| aac-moov-end.m4a  | 48.5 / 48.6 / 48.6 |      48.2 |       0.4 |        17.9 |          17.9 | 374.5 / 68.2 / 53.1 |   117.8 / 121.4 / 42.3 |
| flac.flac         | 32.8 / 32.8 / 32.8 |      32.7 |       0.1 |       114.9 |         115.3 | 238.9 / 38.9 / 32.8 |  832.4 / 211.8 / 119.4 |
| mp3-cbr-art.mp3   | 43.7 / 43.8 / 43.8 |      43.5 |       0.3 |        17.9 |          73.8 | 374.8 / 46.8 / 50.0 | 4107.3 / 168.0 / 104.9 |
| mp3-cbr.mp3       | 32.9 / 32.9 / 32.9 |      32.7 |       0.2 |        17.9 |          71.3 | 242.6 / 49.3 / 37.7 |  4060.8 / 180.3 / 79.0 |
| mp3-vbr-notoc.mp3 | 31.8 / 31.8 / 31.9 |      31.7 |       0.1 |        17.9 |          46.0 | 253.6 / 32.4 / 32.5 |  2465.3 / 130.8 / 63.9 |
| mp3-vbr-xing.mp3  | 31.8 / 31.9 / 31.9 |      31.7 |       0.1 |        17.9 |          43.1 | 270.8 / 32.5 / 34.1 |  1830.7 / 121.5 / 62.2 |
| opus.opus         | 33.0 / 33.2 / 33.2 |      32.6 |       0.5 |        85.1 |          88.8 | 256.2 / 36.6 / 36.1 |   659.9 / 173.9 / 90.1 |
| vorbis.ogg        | 49.9 / 50.0 / 50.0 |      48.5 |       1.6 |        70.0 |          71.4 | 373.0 / 56.1 / 53.0 |   587.1 / 149.5 / 73.9 |
| wav.wav           | 32.8 / 32.8 / 32.8 |      32.7 |       0.0 |        19.4 |          17.8 | 245.0 / 37.9 / 32.9 |   125.1 / 120.9 / 45.0 |

Scan throughput while measuring, tag reads and full decodes: unthrottled 986 and 61, yielding 104 and 8, yielding one at a time 32 and 4.

Real-time playback, 3 decks, loads and seeks during a scan. Cut off: loads or seeks still running when the round ended.

| scan        | xruns | late engine blocks | blocks | load p95 ms | seek p95 ms | cut off | scan files |
| ----------- | ----: | -----------------: | -----: | ----------: | ----------: | ------: | ---------: |
| Unthrottled |     0 |                 16 |   9001 |       341.9 |      2661.8 |       0 |        500 |
| Yield       |     0 |                  0 |   9002 |       147.4 |       180.4 |       0 |        511 |
| OneAtATime  |     0 |                  1 |   9001 |        54.9 |       127.8 |       0 |       1195 |

Against the targets: worst cold TTFA p95 50.0 ms (target 150 ms, pass); worst accurate seek p95 (cue points) 115.3 ms (target 100 ms, FAIL); worst coarse MP3 seek p95 (scrubbing) 17.9 ms (pass); worst TTFA p95 during a scan 374.8 ms unthrottled (FAIL), 68.4 ms yielding (pass), 53.1 ms yielding one at a time (pass); xruns 0 (pass).

Load average at the end: 12.88 21.95 16.29.

## Failures

- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- ssd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- ssd: playback: seek: seek error: requested seek timestamp is out-of-range for stream
- ssd: playback: seek: seek error: requested seek timestamp is out-of-range for stream
- ssd: playback: seek: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: seek mp3-vbr-notoc.mp3 Accurate: seek error: requested seek timestamp is out-of-range for stream
- hdd: playback: seek: seek error: requested seek timestamp is out-of-range for stream
- hdd: playback: seek: seek error: requested seek timestamp is out-of-range for stream
- hdd: playback: seek: seek error: requested seek timestamp is out-of-range for stream
