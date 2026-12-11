# SPK-06 scan cost of the yield rule

10 files in `/home/roboroads/.cache/streamline-spk06-bench`. No deck loads or seeks during these runs. 10 s per run, 3 rounds, runs alternate between the policies. 16 CPU threads, 4 analysis threads. Load average at the start: 6.32 3.37 1.55.

## Profile: ssd

Per second, median (lowest to highest) over the rounds.

| tag readers | scan                    |               tag reads/s |    full decodes/s |
| ----------: | ----------------------- | ------------------------: | ----------------: |
|           2 | unthrottled             |    696.9 (622.3 to 770.5) | 4.0 (3.8 to 15.5) |
|           2 | yielding                |    764.1 (643.3 to 776.7) | 4.4 (3.4 to 13.1) |
|           2 | yielding, one at a time |    282.7 (228.2 to 290.2) |  1.6 (1.6 to 1.6) |
|          16 | unthrottled             | 1082.8 (1013.3 to 1083.8) |  3.9 (3.5 to 3.9) |
|          16 | yielding                | 1085.1 (1054.7 to 1086.6) |  3.5 (3.4 to 3.6) |
|          16 | yielding, one at a time |    431.0 (427.2 to 446.8) |  0.8 (0.7 to 0.8) |

## Profile: hdd

Per second, median (lowest to highest) over the rounds.

| tag readers | scan                    |         tag reads/s |   full decodes/s |
| ----------: | ----------------------- | ------------------: | ---------------: |
|           2 | unthrottled             | 10.4 (10.4 to 10.6) | 1.4 (1.1 to 1.4) |
|           2 | yielding                | 10.3 (10.2 to 10.4) | 1.4 (1.3 to 1.4) |
|           2 | yielding, one at a time | 25.3 (24.3 to 26.3) | 0.5 (0.4 to 0.5) |
|          16 | unthrottled             | 25.6 (25.4 to 25.6) | 0.6 (0.6 to 0.7) |
|          16 | yielding                | 25.0 (24.2 to 25.6) | 0.6 (0.6 to 0.7) |
|          16 | yielding, one at a time | 29.9 (28.0 to 31.4) | 0.4 (0.4 to 0.4) |
