"""Checks on the songs: do the melodies fit the chords, and is the finished file clean?"""

from dataclasses import dataclass
from pathlib import Path

import numpy as np

import effects
from catalogue import Entry
from encode import read, read_tags, tags
from song import Song
from synth import SAMPLE_RATE

HIGHEST_PEAK_DB = -1.0
LONGEST_SILENCE = 2.0
SILENCE_DB = -60.0
LARGEST_OFFSET = 0.001
LOUDNESS_MARGIN = 0.6
LENGTH_MARGIN = 0.1

# Notes that sit well on top of any chord with that third, in semitones above the root.
COLOURS = {"major": {2, 6, 9}, "minor": {2, 5, 9}, "open": {2, 9}}
# The minor third over a dominant chord: the blue note.
BLUE = 3


def melody_clashes(song: Song) -> tuple[list[str], int]:
    """Long or accented melody notes that fight the chord under them, and how many were looked at.
    A short note that moves on by a step is a passing note, and a longer one that falls by a step
    is a suspension. Neither counts."""
    clashes, looked_at = [], 0
    for part in song.parts:
        if not part.is_melody:
            continue
        events = sorted(part.events, key=lambda event: event.start)
        for event, following in zip(events, [*events[1:], None]):
            step = following.pitch - event.pitch if following is not None else 0
            wait = following.start - event.start if following is not None else 0
            passing = (step and abs(step) <= 2 and wait < 1.01) or (-2 <= step < 0 and wait < 2.01)
            on_beat = abs(event.start - round(event.start)) < 1e-3
            if passing or event.length < 0.99 and not (on_beat and event.length >= 0.49):
                continue
            sounding = song.sounding_harmony(event.start)
            if not sounding:
                continue
            chord = sounding[-1]
            looked_at += 1
            tone = round(event.pitch - chord.root) % 12
            intervals = {interval % 12 for interval in chord.intervals}
            third = "major" if 4 in intervals else "minor" if 3 in intervals else "open"
            if tone in intervals or (chord.root + tone) % 12 == chord.bass or tone in COLOURS[third]:
                continue
            if tone == BLUE and {4, 10} <= intervals:
                continue
            if tone in (10, 11) and not intervals & {10, 11}:
                continue
            bar, beat = divmod(event.start, song.beats_per_bar)
            clashes.append(f"{part.name} bar {bar:.0f} beat {beat + 1:g}: {tone} semitones above the root")
    return clashes, looked_at


def disagreements(song: Song) -> list[str]:
    """Bars where two parts play different chords, which means a section is in the wrong place."""
    found = set()
    end = max(start + played.beats for start, played in song.harmony)
    for half_beat in range(round(end * 2)):
        if len({(chord.root, chord.intervals[:2]) for chord in song.sounding_harmony(half_beat / 2)}) > 1:
            found.add(int(half_beat / 2 // song.beats_per_bar))
    return [f"two chords at once in bar {bar}" for bar in sorted(found)]


@dataclass(frozen=True)
class Report:
    seconds: float
    loudness: float
    true_peak_db: float
    problems: list[str]


def checked(entry: Entry, song: Song, sound: np.ndarray, path: Path) -> Report:
    """Decodes the finished file and compares it with what was asked for."""
    decoded = read(path)
    seconds = decoded.shape[1] / SAMPLE_RATE
    level = effects.loudness(decoded)
    peak_db = effects.true_peak_db(decoded)
    problems = [f"melody: {clash}" for clash in melody_clashes(song)[0]] + disagreements(song)
    if abs(seconds - sound.shape[1] / SAMPLE_RATE) > LENGTH_MARGIN:
        problems.append(f"is {seconds:.2f} s, not {sound.shape[1] / SAMPLE_RATE:.2f} s")
    if abs(level - song.loudness) > LOUDNESS_MARGIN:
        problems.append(f"loudness {level:.1f} LUFS, wanted {song.loudness}")
    if peak_db > HIGHEST_PEAK_DB:
        problems.append(f"true peak {peak_db:.2f} dBTP")
    if (silence := longest_silence(decoded)) > LONGEST_SILENCE:
        problems.append(f"{silence:.1f} s of silence")
    if (offset := np.max(np.abs(decoded.mean(axis=1)))) > LARGEST_OFFSET:
        problems.append(f"DC offset {offset:.4f}")
    problems += tag_problems(entry, path)
    return Report(seconds, level, peak_db, problems)


def longest_silence(sound: np.ndarray) -> float:
    """The longest quiet stretch in seconds, looking at 50 ms at a time."""
    size = SAMPLE_RATE // 20
    blocks = np.abs(sound[:, : sound.shape[1] // size * size]).max(axis=0).reshape(-1, size).max(axis=1)
    longest = current = 0
    for quiet in blocks < effects.decibels(SILENCE_DB):
        current = current + 1 if quiet else 0
        longest = max(longest, current)
    return longest * size / SAMPLE_RATE


def tag_problems(entry: Entry, path: Path) -> list[str]:
    found, has_cover = read_tags(path)
    problems = [
        f"tag {name} reads {found.get(name)!r}"
        for name, value in tags(entry).items()
        if found.get(name) != value
    ]
    if "artist" in found and entry.artist is None:
        problems.append("has an artist tag")
    if has_cover != bool(entry.album and entry.album.cover):
        problems.append("cover missing" if not has_cover else "unexpected cover")
    return problems
