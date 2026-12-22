"""A song is a tempo, a key and a set of parts. Rendering turns it into finished stereo audio."""

import zlib
from collections.abc import Callable
from dataclasses import dataclass, field

import numpy as np

import effects
from drums import KITS
from instruments import LineInstrument
from notation import Chart, Chord, Key, Phrase, key, rhythm_hits
from synth import highpass, samples, smooth, swept_lowpass

TAIL_SECONDS = 7.0
# Loudness of each drum when a kit plays at level 0. Peaks are short, so these sit below the melody.
DRUM_LEVELS = {
    "kick": -19, "snare": -21, "clap": -22, "hat": -32, "open_hat": -31, "rim": -27, "snap": -27, "shaker": -34,
    "tambourine": -33, "ride": -31, "crash": -27, "conga": -26, "low_conga": -26, "cowbell": -31, "block": -30,
    "high_tom": -23, "mid_tom": -23, "low_tom": -23, "sweep": -31, "stick": -25, "timpani": -21, "drum": -21,
    "triangle": -33, "riser": -29, "swell": -29,
}  # fmt: skip


@dataclass
class Event:
    start: float
    length: float
    pitch: float
    velocity: float


@dataclass
class Part:
    """One instrument in the mix. `level` is the loudness it is set to, in LUFS."""

    song: "Song"
    name: str
    instrument: Callable | LineInstrument
    level: float
    pan: float = 0.0
    room: float = 0.18
    echo: float = 0.0
    duck: float = 0.0
    looseness: float = 0.006
    low_cut: float = 0.0
    is_melody: bool = False
    effect: Callable | None = None
    events: list[Event] = field(default_factory=list)
    volume_points: list[tuple[float, float]] = field(default_factory=list)
    filter_points: list[tuple[float, float]] = field(default_factory=list)

    def play(
        self, phrase: Phrase, bar: float = 0, times: int = 1, transpose: int = 0, volume: float = 1.0
    ) -> "Part":
        for repeat in range(times):
            start = bar * self.song.beats_per_bar + repeat * phrase.beats
            if phrase.chart is not None:
                self.song.harmony.append((start, phrase.chart.transposed(transpose)))
            for note in phrase.notes:
                velocity = min(1.0, note.velocity * volume)
                self.events.append(Event(start + note.start, note.length, note.pitch + transpose, velocity))
        return self

    def volume(self, *points: tuple[float, float]) -> "Part":
        """Volume moves in dB, as (bar, dB) points."""
        self.volume_points = list(points)
        return self

    def sweep(self, *points: tuple[float, float]) -> "Part":
        """A low-pass filter that moves, as (bar, Hz) points."""
        self.filter_points = list(points)
        return self


class Drums:
    """A kit. Each drum gets its own part, so each sits at its own level."""

    def __init__(
        self, song: "Song", kit: str, level: float, room: float, looseness: float, trims: dict[str, float]
    ):
        self.song, self.kit, self.level, self.room = song, kit, level, room
        self.looseness, self.trims = looseness, trims
        self.parts: dict[str, Part] = {}

    def part(self, drum: str) -> Part:
        if drum not in self.parts:
            sound = KITS[self.kit][drum]
            level = DRUM_LEVELS[drum] + self.level + self.trims.get(drum, 0)
            room = self.room * (0.25 if drum == "kick" else 1.0)
            self.parts[drum] = self.song.add_part(
                f"drum:{drum}",
                lambda frequency, length, velocity, rng: sound(velocity, rng),
                level,
                room=room,
                looseness=0.0 if drum == "kick" else self.looseness,
            )
        return self.parts[drum]

    def play(
        self,
        patterns: dict[str, str],
        bar: float,
        bars: int = 1,
        steps_per_beat: int = 4,
        volume: float = 1.0,
    ) -> None:
        """Loops rhythm strings over `bars` bars. A pattern may be shorter or longer than a bar."""
        for drum, rhythm in patterns.items():
            hits = rhythm_hits(rhythm, steps_per_beat)
            pattern_beats = len(rhythm.replace(" ", "")) / steps_per_beat
            first = bar * self.song.beats_per_bar
            for loop in range(int(np.ceil(bars * self.song.beats_per_bar / pattern_beats))):
                for start, length, velocity in hits:
                    beat = loop * pattern_beats + start
                    if beat < bars * self.song.beats_per_bar - 1e-6:
                        self.part(drum).events.append(Event(first + beat, length, 60, velocity * volume))

    def hit(self, drum: str, bar: float, velocity: float = 0.85) -> None:
        self.part(drum).events.append(Event(bar * self.song.beats_per_bar, 1, 60, velocity))


class Song:
    def __init__(
        self,
        name: str,
        bpm: float,
        in_key: str,
        beats_per_bar: float = 4,
        swing: float = 0.0,
        swing_unit: float = 0.5,
        loudness: float = -14.0,
        balance: str = "natural",
        room: str = "hall",
        room_level: float = 1.0,
        echo_beats: float = 0.75,
        glue: float = 1.0,
    ):
        self.name, self.bpm, self.beats_per_bar = name, bpm, beats_per_bar
        self.key: Key = key(in_key)
        self.swing, self.swing_unit = swing, swing_unit
        self.loudness, self.balance, self.glue = loudness, balance, glue
        self.room, self.room_level, self.echo_beats = room, room_level, echo_beats
        self.rng = np.random.default_rng(zlib.crc32(name.encode()))
        self.parts: list[Part] = []
        self.harmony: list[tuple[float, Chart]] = []
        self.tempo_points: list[tuple[float, float]] = [(0.0, bpm)]
        self.shape_points: list[tuple[float, float]] = []
        self.fade: tuple[float, float] | None = None
        self.dust = 0.0
        self.tape_wear = 0.0

    # Writing

    def add_part(self, name: str, instrument, level: float, **settings) -> Part:
        part = Part(self, name, instrument, level, **settings)
        self.parts.append(part)
        return part

    def lead(self, name: str, instrument, level: float, **settings) -> Part:
        """A part whose notes are checked against the chords."""
        return self.add_part(name, instrument, level, is_melody=True, **settings)

    def drums(
        self, kit: str, level: float = 0.0, room: float = 0.1, looseness: float = 0.004, **trims: float
    ) -> Drums:
        return Drums(self, kit, level, room, looseness, trims)

    def slow_down(self, from_bar: float, to_bar: float, factor: float) -> None:
        """Eases the tempo from one bar to another, the way players end a piece."""
        self.tempo_points += [
            (from_bar * self.beats_per_bar, self.bpm),
            (to_bar * self.beats_per_bar, self.bpm * factor),
        ]

    def shape(self, *points: tuple[float, float]) -> None:
        """How the whole song grows and shrinks, as (bar, dB) points."""
        self.shape_points = list(points)

    def fade_out(self, from_bar: float, to_bar: float) -> None:
        self.fade = (from_bar * self.beats_per_bar, to_bar * self.beats_per_bar)

    # Time

    def prepare_clock(self) -> None:
        last_beat = max(event.start + event.length for part in self.parts for event in part.events) + 64
        self.clock_beats = np.arange(0, last_beat, 1 / 16)
        beats, tempos = zip(*sorted(self.tempo_points))
        pace = 60 / np.interp(self.clock_beats, beats, tempos)
        steps = np.concatenate([[0], np.cumsum((pace[1:] + pace[:-1]) / 2 / 16)])
        self.clock_seconds = steps + 0.03

    def seconds(self, beat: float) -> float:
        if self.swing:
            pair = 2 * self.swing_unit
            whole, inside = divmod(beat + 1e-9, pair)
            share = inside / pair
            bent = (
                share * (1 + 2 * self.swing)
                if share < 0.5
                else 0.5 + self.swing + (share - 0.5) * (1 - 2 * self.swing)
            )
            beat = whole * pair + bent * pair
        return float(np.interp(beat, self.clock_beats, self.clock_seconds))

    def bar_curve(self, points: list[tuple[float, float]], count: int) -> np.ndarray:
        at = [samples(self.seconds(bar * self.beats_per_bar)) for bar, _ in points]
        return np.interp(np.arange(count), at, [value for _, value in points])

    # Sound

    def render_part(self, part: Part, count: int) -> np.ndarray:
        out = np.zeros((2, count))
        placed = []
        # A chord moves as one hand, so its notes share their timing error.
        errors: dict[float, float] = {}
        for event in sorted(part.events, key=lambda event: (event.start, event.pitch)):
            error = errors.setdefault(
                event.start, self.rng.normal(0, part.looseness) if part.looseness else 0.0
            )
            start = max(0.0, self.seconds(event.start) + np.clip(error, -0.02, 0.02))
            end = max(start + 0.03, self.seconds(event.start + event.length))
            velocity = float(np.clip(event.velocity * (1 + self.rng.normal(0, 0.05)), 0.1, 1.0))
            placed.append((start, end - start, 440 * 2 ** ((event.pitch - 69) / 12), velocity))
        if isinstance(part.instrument, LineInstrument):
            return part.instrument.render(placed, count, self.rng)
        takes: dict[tuple, np.ndarray] = {}
        for index, (start, length, frequency, velocity) in enumerate(placed):
            # Notes that are nearly the same share one of two takes.
            length, velocity = round(length / 0.03) * 0.03 + 0.03, round(velocity * 12) / 12
            name = (round(frequency, 2), round(length, 2), velocity, index % 2)
            if name not in takes:
                seed = zlib.crc32(repr((part.name, name)).encode())
                takes[name] = part.instrument(
                    frequency, length, velocity, np.random.default_rng(seed)
                ).astype(np.float32)
            take = takes[name]
            first = samples(start)
            size = min(take.shape[1], count - first)
            out[:, first : first + size] += take[:, :size]
        return out

    def mix(self) -> np.ndarray:
        self.prepare_clock()
        end = max(self.seconds(event.start + event.length) for part in self.parts for event in part.events)
        count = samples(end + TAIL_SECONDS)
        kicks = [
            self.seconds(e.start) for part in self.parts if part.name == "drum:kick" for e in part.events
        ]
        dry, wet, echoes = (np.zeros((2, count), np.float32) for _ in range(3))
        for part in self.parts:
            if not part.events:
                continue
            sound = self.render_part(part, count)
            if part.low_cut:
                sound = highpass(sound, part.low_cut)
            if part.effect:
                sound = part.effect(sound)
            sound *= effects.decibels(part.level - effects.loudness(sound))
            if part.filter_points:
                curve = np.exp(
                    self.bar_curve([(bar, np.log(hertz)) for bar, hertz in part.filter_points], count)
                )
                sound = swept_lowpass(sound, curve, 0.9)
            if part.volume_points:
                sound *= effects.decibels(smooth(self.bar_curve(part.volume_points, count), 0.02))
            if part.duck and kicks:
                sound *= effects.ducking(kicks, count, part.duck, min(0.32, 48 / self.bpm))
            if part.pan:
                sound *= np.array([[min(1.0, 1 - part.pan)], [min(1.0, 1 + part.pan)]])
            dry += sound.astype(np.float32)
            wet += (part.room * self.room_level * sound).astype(np.float32)
            echoes += (part.echo * sound).astype(np.float32)
        if np.any(echoes):
            bounced = effects.echo(echoes, self.echo_beats * 60 / self.bpm)
            dry += bounced.astype(np.float32)
            wet += (0.25 * bounced).astype(np.float32)
        out = dry + effects.reverb(wet, self.room)
        if self.shape_points:
            out *= effects.decibels(smooth(self.bar_curve(self.shape_points, count), 0.05))
        # Stop where only the last of the reverb is left.
        level = np.max(np.abs(out), axis=0)
        audible = np.nonzero(level > level.max() * effects.decibels(-56))[0]
        return out[:, : min(count, audible[-1] + samples(0.4))]

    def render(self) -> np.ndarray:
        """The finished song: two channels at 48 kHz."""
        out = self.mix()
        if self.tape_wear:
            out = effects.tape(out, self.rng, self.tape_wear)
        if self.dust:
            level = 10 ** ((effects.loudness(out) + 18) / 20)
            out = out + effects.vinyl(out.shape[1], self.rng, 0.02 * self.dust * level)
        target = self.loudness
        for _ in range(2):
            final = self.finished(effects.mastered(out, target, self.balance, glue=self.glue))
            miss = self.loudness - effects.loudness(final)
            if abs(miss) < 0.3:
                break
            target += miss
        return final

    def finished(self, out: np.ndarray) -> np.ndarray:
        """The fade-out, a soft last moment and no DC offset."""
        if self.fade:
            start, stop = (samples(self.seconds(beat)) for beat in self.fade)
            gain = np.ones(out.shape[1])
            gain[start:stop] = np.cos(np.linspace(0, np.pi / 2, stop - start)) ** 1.5
            gain[stop:] = 0
            out = out * gain
            out = out[:, : stop + samples(0.05)]
        out = out - np.mean(out, axis=1, keepdims=True)
        edge = samples(1.2)
        out[:, -edge:] *= 0.5 + 0.5 * np.cos(np.pi * np.arange(1, edge + 1) / edge)
        return out

    # For the checks

    def sounding_harmony(self, beat: float) -> list[Chord]:
        """The chords playing at a beat, one for every part that follows a chart."""
        return [
            played.at(beat - start)
            for start, played in self.harmony
            if start <= beat + 1e-6 < start + played.beats
        ]
