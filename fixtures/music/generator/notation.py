"""Short text to notes: chord charts, melodies in scale degrees and rhythm strings.

A chart is `"Fmaj9 | Em7 A7 | Dm9 | %"`: bars split by `|`, chords in a bar share it evenly,
`%` holds the previous chord. A melody is `"5e 6e 1'q r h | ..."`: a scale degree with an
optional `#` or `b`, `'` or `,` for the octave, and its length (w h q e s, t for a triplet
eighth, dots allowed, letters add up). A bar that doesn't add up is an error.
"""

import re
from dataclasses import dataclass, field, replace
from itertools import combinations

NOTE_NUMBERS = {"C": 0, "D": 2, "E": 4, "F": 5, "G": 7, "A": 9, "B": 11}
SCALES = {
    "major": (0, 2, 4, 5, 7, 9, 11),
    "minor": (0, 2, 3, 5, 7, 8, 10),
    "dorian": (0, 2, 3, 5, 7, 9, 10),
    "mixolydian": (0, 2, 4, 5, 7, 9, 10),
    "lydian": (0, 2, 4, 6, 7, 9, 11),
}
CHORD_INTERVALS = {
    "": (0, 4, 7),
    "5": (0, 7),
    "m": (0, 3, 7),
    "dim": (0, 3, 6),
    "aug": (0, 4, 8),
    "sus2": (0, 2, 7),
    "sus4": (0, 5, 7),
    "add9": (0, 4, 7, 14),
    "madd9": (0, 3, 7, 14),
    "6": (0, 4, 7, 9),
    "m6": (0, 3, 7, 9),
    "69": (0, 4, 7, 9, 14),
    "7": (0, 4, 7, 10),
    "m7": (0, 3, 7, 10),
    "maj7": (0, 4, 7, 11),
    "mmaj7": (0, 3, 7, 11),
    "dim7": (0, 3, 6, 9),
    "m7b5": (0, 3, 6, 10),
    "7sus4": (0, 5, 7, 10),
    "7b9": (0, 4, 7, 10, 13),
    "7#9": (0, 4, 7, 10, 15),
    "7#5": (0, 4, 8, 10),
    "7#11": (0, 4, 7, 10, 18),
    "maj7#11": (0, 4, 7, 11, 18),
    "9": (0, 4, 7, 10, 14),
    "m9": (0, 3, 7, 10, 14),
    "maj9": (0, 4, 7, 11, 14),
    "9sus4": (0, 5, 7, 10, 14),
    "m11": (0, 3, 7, 10, 14, 17),
    "13": (0, 4, 7, 10, 14, 21),
    "13sus4": (0, 5, 7, 10, 14, 21),
    "13b9": (0, 4, 7, 10, 13, 21),
}
NOTE_LENGTHS = {"w": 4.0, "h": 2.0, "q": 1.0, "e": 0.5, "s": 0.25, "t": 1 / 3}

CHORD_TOKEN = re.compile(r"^([A-G])([#b]?)([^/]*)(?:/([A-G])([#b]?))?$")
MELODY_TOKEN = re.compile(r"^([#b]*)([1-9rA]|a)([',]*)([whqest.]+)$")


@dataclass(frozen=True)
class Chord:
    root: int
    intervals: tuple[int, ...]
    bass: int
    start: float
    length: float

    @property
    def end(self) -> float:
        return self.start + self.length


@dataclass(frozen=True)
class Note:
    start: float
    length: float
    pitch: float
    velocity: float = 0.75


@dataclass(frozen=True)
class Chart:
    chords: tuple[Chord, ...]
    beats: float

    def __add__(self, other: "Chart") -> "Chart":
        moved = tuple(replace(chord, start=chord.start + self.beats) for chord in other.chords)
        return Chart(self.chords + moved, self.beats + other.beats)

    def __mul__(self, times: int) -> "Chart":
        whole = self
        for _ in range(times - 1):
            whole = whole + self
        return whole

    def transposed(self, semitones: int) -> "Chart":
        moved = (
            replace(chord, root=(chord.root + semitones) % 12, bass=(chord.bass + semitones) % 12)
            for chord in self.chords
        )
        return Chart(tuple(moved), self.beats)

    def at(self, beat: float) -> Chord:
        beat = beat % self.beats
        return next(chord for chord in reversed(self.chords) if chord.start <= beat + 1e-6)

    def after(self, chord: Chord) -> Chord:
        return self.at((chord.end + 1e-3) % self.beats)


@dataclass(frozen=True)
class Phrase:
    notes: tuple[Note, ...]
    beats: float
    chart: Chart | None = field(default=None)

    def __add__(self, other: "Phrase") -> "Phrase":
        moved = tuple(replace(note, start=note.start + self.beats) for note in other.notes)
        return Phrase(self.notes + moved, self.beats + other.beats)

    def __mul__(self, times: int) -> "Phrase":
        whole = self
        for _ in range(times - 1):
            whole = whole + self
        return replace(whole, chart=self.chart)

    def transposed(self, semitones: float) -> "Phrase":
        return replace(self, notes=tuple(replace(n, pitch=n.pitch + semitones) for n in self.notes))

    def staccato(self, share: float) -> "Phrase":
        return replace(self, notes=tuple(replace(n, length=n.length * share) for n in self.notes))


@dataclass(frozen=True)
class Key:
    tonic: int
    scale: tuple[int, ...]

    def pitch(self, degree: int, octave: int, accidental: int = 0) -> int:
        steps = degree - 1
        return 12 * (octave + 1 + steps // 7) + self.tonic + self.scale[steps % 7] + accidental

    def shifted(self, pitch: float, steps: int) -> int:
        """The scale note `steps` away, for lines in thirds or sixths."""
        ladder = [12 * octave + self.tonic + tone for octave in range(-1, 11) for tone in self.scale]
        nearest = min(range(len(ladder)), key=lambda index: abs(ladder[index] - pitch))
        return ladder[nearest + steps]


def key(name: str) -> Key:
    tonic, scale = name.split()
    return Key(pitch_class(tonic), SCALES[scale])


def pitch_class(name: str) -> int:
    return (NOTE_NUMBERS[name[0]] + name.count("#") - name.count("b")) % 12


def chart(text: str, beats_per_bar: float = 4) -> Chart:
    chords: list[Chord] = []
    bars = [bar.split() for bar in text.split("|")]
    for bar_index, names in enumerate(bars):
        length = beats_per_bar / len(names)
        for index, name in enumerate(names):
            start = bar_index * beats_per_bar + index * length
            if name == "%":
                chords[-1] = replace(chords[-1], length=chords[-1].length + length)
                continue
            match = CHORD_TOKEN.match(name)
            if match is None or match[3] not in CHORD_INTERVALS:
                raise ValueError(f"unknown chord {name!r} in {text!r}")
            root = pitch_class(match[1] + match[2])
            bass = pitch_class(match[4] + match[5]) if match[4] else root
            chords.append(Chord(root, CHORD_INTERVALS[match[3]], bass, start, length))
    return Chart(tuple(chords), len(bars) * beats_per_bar)


def note_length(letters: str) -> float:
    lengths: list[float] = []
    for letter in letters:
        if letter == ".":
            lengths[-1] *= 1.5
        else:
            lengths.append(NOTE_LENGTHS[letter])
    return sum(lengths)


def tokens(text: str, beats_per_bar: float) -> list[tuple[re.Match, float, float]]:
    """Every token with its start and length in beats. Checks that each bar is full."""
    found = []
    for bar_index, bar in enumerate(text.split("|")):
        position = 0.0
        for token in bar.split():
            match = MELODY_TOKEN.match(token)
            if match is None:
                raise ValueError(f"unknown note {token!r} in bar {bar_index + 1} of {text!r}")
            length = note_length(match[4])
            found.append((match, bar_index * beats_per_bar + position, length))
            position += length
        if abs(position - beats_per_bar) > 1e-6:
            raise ValueError(f"bar {bar_index + 1} has {position} beats: {bar!r}")
    return found


def melody(
    text: str, in_key: Key, octave: int = 4, beats_per_bar: float = 4, velocity: float = 0.75
) -> Phrase:
    """A line in scale degrees. Higher notes and notes on the beat come out a little louder."""
    notes = []
    for match, start, length in tokens(text, beats_per_bar):
        if match[2] == "r":
            continue
        accidental = match[1].count("#") - match[1].count("b")
        shift = match[3].count("'") - match[3].count(",")
        pitch = in_key.pitch(int(match[2]), octave + shift, accidental)
        accent = 0.05 if start % beats_per_bar < 1e-6 else 0.0 if start % 1 < 1e-6 else -0.06
        notes.append(Note(start, length, pitch, velocity + accent))
    if notes:
        middle = sum(note.pitch for note in notes) / len(notes)
        notes = [
            replace(n, velocity=min(1.0, max(0.2, n.velocity + (n.pitch - middle) * 0.008))) for n in notes
        ]
    return Phrase(tuple(notes), (text.count("|") + 1) * beats_per_bar)


def harmonised(phrase: Phrase, in_key: Key, steps: int, volume: float = 0.8) -> Phrase:
    notes = tuple(
        replace(n, pitch=in_key.shifted(n.pitch, steps), velocity=n.velocity * volume) for n in phrase.notes
    )
    return replace(phrase, notes=notes)


def voicing_tones(chord: Chord, size: int) -> list[int]:
    """The chord tones that say the most: third, seventh and extensions before fifth and root."""
    ordered = [i for i in chord.intervals if i % 12 in (3, 4, 5, 2) and i < 12]
    ordered += [i for i in chord.intervals if i in (9, 10, 11)]
    ordered += [i for i in chord.intervals if i > 12]
    ordered += [i for i in chord.intervals if i in (6, 7, 8)]
    ordered += [0]
    return [(chord.root + interval) % 12 for interval in ordered[:size]]


def voicings(harmony: Chart, low: int, high: int, size: int = 4) -> list[tuple[int, ...]]:
    """One voicing per chord between two MIDI notes, each as close as possible to the one before."""
    chosen: list[tuple[int, ...]] = []
    for chord in harmony.chords:
        wanted = voicing_tones(chord, size)
        pool = [pitch for pitch in range(low, high + 1) if pitch % 12 in wanted]
        best, best_cost = None, float("inf")
        for candidate in combinations(pool, len(wanted)):
            if len({pitch % 12 for pitch in candidate}) < len(wanted):
                continue
            gaps = [upper - lower for lower, upper in zip(candidate, candidate[1:])]
            cost = 3.0 * sum(gap == 1 for gap in gaps) + 1.5 * sum(gap > 7 for gap in gaps)
            cost += 6.0 * (bool(gaps) and gaps[-1] == 1)
            cost += 2.5 * (candidate[0] < 52 and bool(gaps) and gaps[0] < 5)
            cost += 0.12 * abs(sum(candidate) / len(candidate) - (low + high) / 2)
            if chosen and len(chosen[-1]) == len(candidate):
                cost += 0.5 * sum(abs(a - b) for a, b in zip(candidate, chosen[-1]))
            if cost < best_cost:
                best, best_cost = candidate, cost
        if best is None:
            raise ValueError(f"no voicing for {chord} between {low} and {high}")
        chosen.append(best)
    return chosen


def pads(harmony: Chart, low: int = 52, high: int = 74, size: int = 4, velocity: float = 0.7) -> Phrase:
    """Every chord held for its full length."""
    notes = tuple(
        Note(chord.start, chord.length, pitch, velocity)
        for chord, pitches in zip(harmony.chords, voicings(harmony, low, high, size))
        for pitch in pitches
    )
    return Phrase(notes, harmony.beats, harmony)


def rhythm_hits(rhythm: str, steps_per_beat: int) -> list[tuple[float, float, float]]:
    """Start, length and velocity of each hit. `X` loud, `x` normal, `o` soft, `-` holds, `.` rests."""
    pattern = rhythm.replace(" ", "")
    hits = []
    for index, symbol in enumerate(pattern):
        if symbol in "Xxo":
            held = len(pattern[index + 1 :]) - len(pattern[index + 1 :].lstrip("-"))
            velocity = {"X": 0.95, "x": 0.75, "o": 0.45}[symbol]
            hits.append((index / steps_per_beat, (1 + held) / steps_per_beat, velocity))
    return hits


def comp(
    harmony: Chart,
    rhythm: str,
    low: int = 52,
    high: int = 74,
    size: int = 4,
    steps_per_beat: int = 4,
    push: bool = True,
    spread: float = 0.0,
) -> Phrase:
    """Chords in a looping rhythm. With `push`, a hit just before a change plays the next chord."""
    voiced = dict(zip(harmony.chords, voicings(harmony, low, high, size)))
    pattern_beats = len(rhythm.replace(" ", "")) / steps_per_beat
    notes = []
    for loop in range(round(harmony.beats / pattern_beats)):
        for start, length, velocity in rhythm_hits(rhythm, steps_per_beat):
            position = loop * pattern_beats + start
            chord = harmony.at(position)
            if push and chord.end - position <= 0.5 and start % 1 > 0 and length >= 0.5:
                chord = harmony.after(chord)
            for index, pitch in enumerate(voiced[chord]):
                notes.append(Note(position + index * spread, length, pitch, velocity))
    return Phrase(tuple(notes), harmony.beats, harmony)


def arpeggio(
    harmony: Chart,
    order: str,
    step: float = 0.5,
    low: int = 55,
    high: int = 76,
    size: int = 4,
    ring: float = 1.0,
    velocity: float = 0.65,
) -> Phrase:
    """Broken chords. `order` picks voices from the bottom; past the top one it goes up an octave."""
    voiced = dict(zip(harmony.chords, voicings(harmony, low, high, size)))
    picks = order.split()
    notes = []
    for index in range(round(harmony.beats / step)):
        pick = picks[index % len(picks)]
        if pick == ".":
            continue
        chord = harmony.at(index * step)
        octave, voice = divmod(int(pick), len(voiced[chord]))
        accent = 0.1 if index % len(picks) == 0 else 0.0
        notes.append(Note(index * step, step * ring, voiced[chord][voice] + 12 * octave, velocity + accent))
    return Phrase(tuple(notes), harmony.beats, harmony)


def guitar_shape(chord: Chord, strings: int = 6, lowest: int = 40) -> list[int]:
    """An open spread: bass note, then chord tones going up in steps of at least a third."""
    pitches = [lowest + (chord.bass - lowest) % 12]
    tones = {(chord.root + interval) % 12 for interval in chord.intervals}
    essential = {(chord.root + i) % 12 for i in chord.intervals if i % 12 not in (0, 7)}
    while len(pitches) < strings:
        gap = 7 if len(pitches) == 1 else 3
        options = [p for p in range(pitches[-1] + gap, pitches[-1] + gap + 7) if p % 12 in tones]
        missing = [p for p in options if p % 12 in essential and p % 12 not in {q % 12 for q in pitches}]
        pitches.append((missing or options)[0])
    return pitches


def strum(harmony: Chart, rhythm: str, steps_per_beat: int = 2, strings: int = 6, lowest: int = 40) -> Phrase:
    """Guitar strums. `D` and `U` are down and up strokes, `d` and `u` softer ones, `-` rings on."""
    pattern = rhythm.replace(" ", "")
    pattern_beats = len(pattern) / steps_per_beat
    notes = []
    for loop in range(round(harmony.beats / pattern_beats)):
        for index, symbol in enumerate(pattern):
            if symbol in "-.":
                continue
            rest = pattern[index + 1 :]
            held = len(rest) - len(rest.lstrip("-"))
            position = loop * pattern_beats + index / steps_per_beat
            shape = guitar_shape(harmony.at(position), strings, lowest)
            down = symbol in "Dd"
            played = shape if down else list(reversed(shape))[:4]
            for order, pitch in enumerate(played):
                velocity = (0.85 if symbol in "DU" else 0.55) - 0.03 * order
                notes.append(Note(position + order * 0.022, (1 + held) / steps_per_beat, pitch, velocity))
    return Phrase(tuple(notes), harmony.beats, harmony)


def fingerpick(
    harmony: Chart, order: str, step: float = 0.5, strings: int = 5, ring: float = 3.0, lowest: int = 40
) -> Phrase:
    """Picked guitar: `order` counts strings from the bass note up."""
    picks = order.split()
    notes = []
    for index in range(round(harmony.beats / step)):
        pick = picks[index % len(picks)]
        if pick == ".":
            continue
        position = index * step
        chord = harmony.at(position)
        shape = guitar_shape(chord, strings, lowest)
        string = int(pick)
        length = min(step * ring, max(step, chord.end - position))
        notes.append(Note(position, length, shape[string], 0.8 if string == 0 else 0.6))
    return Phrase(tuple(notes), harmony.beats, harmony)


def bass(harmony: Chart, line: str, low: int = 28, beats_per_bar: float = 4, velocity: float = 0.8) -> Phrase:
    """A looping bass pattern in chord degrees: 1 is the bass note, 3 5 7 the chord's own tones,
    8 the octave, `a` and `A` lead into the next chord from a semitone below or above."""
    line_tokens = tokens(line, beats_per_bar)
    line_beats = (line.count("|") + 1) * beats_per_bar
    notes = []
    for loop in range(round(harmony.beats / line_beats)):
        for match, start, length in line_tokens:
            if match[2] == "r":
                continue
            position = loop * line_beats + start
            chord = harmony.at(position)
            shift = 12 * (match[3].count("'") - match[3].count(","))
            if match[2] in "aA":
                target = low + (harmony.after(chord).bass - low) % 12
                pitch = target - 1 if match[2] == "a" else target + 1
            else:
                pitch = low + (chord.bass - low) % 12 + bass_interval(chord, int(match[2]))
            pitch += shift + match[1].count("#") - match[1].count("b")
            accent = 0.08 if start % beats_per_bar == 0 else 0.0
            notes.append(Note(position, length, pitch, velocity + accent))
    return Phrase(tuple(notes), harmony.beats, harmony)


def bass_interval(chord: Chord, degree: int) -> int:
    if degree == 1:
        return 0
    offset = (chord.root - chord.bass) % 12
    own = {i % 12 for i in chord.intervals}
    choices = {2: (2, 1), 3: (3, 4, 5), 4: (5,), 5: (7, 6, 8), 6: (9, 8), 7: (10, 11, 9), 8: (12,), 9: (14,)}[
        degree
    ]
    if degree == 7 and not own & {9, 10, 11}:
        return offset + 10
    return offset + next((interval for interval in choices if interval % 12 in own), choices[0])


def walking(harmony: Chart, rng, low: int = 33, high: int = 52) -> Phrase:
    """A quarter-note line: root on the change, chord tones in between, then a step into the next root."""
    notes = []
    previous = (low + high) / 2 - 3
    for chord in harmony.chords:
        roots = [p for p in range(low, high + 1) if p % 12 == chord.bass]
        root = min(roots, key=lambda pitch: abs(pitch - previous))
        next_roots = [p for p in range(low, high + 1) if p % 12 == harmony.after(chord).bass]
        beats = round(chord.length)
        line = [root]
        goal = min(next_roots, key=lambda pitch: abs(pitch - root - rng.choice([-4, 4])))
        tones = [
            p
            for p in range(low, high + 1)
            if (p - chord.root) % 12 in {i % 12 for i in chord.intervals if i < 12}
        ]
        for beat in range(1, beats):
            if beat == beats - 1:
                approaches = [goal - 1, goal + 1, goal + 2, goal - 2]
                line.append(next(p for p in approaches[rng.integers(2) :] if p != line[-1]))
                continue
            ideal = root + (goal - root) * beat / beats + rng.choice([-3, 0, 3])
            options = sorted((p for p in tones if p != line[-1]), key=lambda pitch: abs(pitch - ideal))
            line.append(options[0])
        for beat, pitch in enumerate(line):
            notes.append(Note(chord.start + beat, 0.92, pitch, 0.8 if beat % 2 else 0.72))
        previous = line[-1]
    return Phrase(tuple(notes), harmony.beats, harmony)
