"""One song from notes to a checked file. A module of its own, so worker processes can find it."""

import time
from pathlib import Path

import effects
from catalogue import Entry
from check import HIGHEST_PEAK_DB, checked
from encode import read, write


def make(entry: Entry, folder: Path) -> tuple[str, list[str]]:
    started = time.monotonic()
    song = entry.compose()
    sound = song.render()
    path = write(entry, sound, folder)
    # Lossy encoders push some peaks up again, so such a song gets a lower ceiling and a second go.
    overshoot = effects.true_peak_db(read(path)) - HIGHEST_PEAK_DB
    if overshoot > 0:
        sound = effects.limited(sound, effects.true_peak_db(sound) - overshoot - 0.3)
        path = write(entry, sound, folder)
    report = checked(entry, song, sound, path)
    minutes, seconds = divmod(round(report.seconds), 60)
    size = path.stat().st_size / 1e6
    summary = (
        f"{entry.name:32} {minutes}:{seconds:02}  {report.loudness:6.1f} LUFS  {report.true_peak_db:5.1f} dBTP  "
        f"{size:5.1f} MB  made in {time.monotonic() - started:3.0f} s"
    )
    return summary, report.problems
