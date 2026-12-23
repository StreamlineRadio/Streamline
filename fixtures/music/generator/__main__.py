"""The command line behind generate.sh."""

import argparse
import sys
import time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from catalogue import SONGS, chosen
from making import make


def main() -> int:
    parser = argparse.ArgumentParser(prog="generate.sh", description="Makes the test songs.")
    parser.add_argument("folder", nargs="?", type=Path, metavar="OUT_DIR", help="where the songs go")
    parser.add_argument(
        "--only", default="", metavar="NAMES", help="songs or styles to make, split by commas"
    )
    parser.add_argument(
        "--jobs", type=int, default=2, metavar="N", help="songs to make at the same time (default: 2)"
    )
    parser.add_argument("--list", action="store_true", help="show the songs and stop")
    options = parser.parse_args()

    entries = chosen([name for name in options.only.split(",") if name])
    if options.list:
        for entry in entries:
            print(f"{entry.style:14} {entry.name:32} {entry.file_name}")
        return 0

    options.folder.mkdir(parents=True, exist_ok=True)
    started, failed = time.monotonic(), 0
    with ProcessPoolExecutor(options.jobs) as pool:
        running = [pool.submit(make, entry, options.folder) for entry in entries]
        for number, job in enumerate(running, 1):
            summary, problems = job.result()
            print(f"[{number:2}/{len(entries)}] {summary}", flush=True)
            for problem in problems:
                print(f"        problem: {problem}", flush=True)
            failed += bool(problems)
    print(
        f"{len(entries)} of {len(SONGS)} songs in {options.folder}, {(time.monotonic() - started) / 60:.1f} minutes"
    )
    if failed:
        print(f"{failed} songs have problems", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
