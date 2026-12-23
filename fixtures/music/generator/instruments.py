"""Pitched instruments. Most play one note at a time as `(frequency, length, velocity, rng)` and
return stereo. The ones made by `line_instrument` play a whole melody in one breath, so they can
glide and lean on notes."""

from collections.abc import Callable
from dataclasses import dataclass

import numpy as np

from synth import (
    SAMPLE_RATE,
    bandpass,
    decay,
    envelope,
    fade_edges,
    highpass,
    lowpass,
    noise,
    oscillator,
    peaking,
    plucked,
    samples,
    saturate,
    sine,
    smooth,
    struck,
    swept_lowpass,
    time_axis,
)


def both(signal: np.ndarray) -> np.ndarray:
    return np.stack([signal, signal])


# Keys


def piano(frequency, length, velocity, rng, softness: float = 0.0, release: float = 0.25):
    """Stiff strings with two or three per note, a hammer that gets brighter when hit harder."""
    orders = np.arange(1, 33)
    stiffness = 0.00018 * (frequency / 220) ** 1.1
    frequencies = orders * frequency * np.sqrt(1 + stiffness * orders**2)
    hammer = (1500 + 3200 * velocity**1.5) * (1 - 0.6 * softness) * (frequency / 260) ** 0.3
    amplitudes = np.exp(-frequencies / hammer) / orders**0.55 * (0.25 + np.abs(np.sin(np.pi * orders / 7.3)))
    fall_time = 11 * (110 / frequency) ** 0.55
    out = struck(
        frequencies, amplitudes, fall_time / (1 + 0.32 * (orders - 1)), length, rng, release, shimmer=0.55
    )
    out *= velocity / np.sqrt(np.sum(amplitudes**2))
    knock = lowpass(noise(samples(0.05), rng), 900 - 500 * softness) * decay(samples(0.05), 0.035)
    size = min(len(knock), out.shape[1])
    out[:, :size] += (0.10 + 0.10 * softness) * velocity * knock[:size]
    position = np.clip((np.log2(frequency / 330)) / 5, -0.35, 0.35)
    out *= np.array([[1 - position], [1 + position]])
    return fade_edges(out, 0.002 + 0.006 * softness, 0.01)


def felt_piano(frequency, length, velocity, rng):
    """The same piano with a strip of felt on the strings."""
    return piano(frequency, length, velocity, rng, softness=1.0, release=0.45)


def electric_piano(frequency, length, velocity, rng):
    """Tines: a sine bent by itself, with a short bell on top."""
    release = 0.22
    count = samples(length) + samples(release)
    fall_time = 5.5 * (220 / frequency) ** 0.4
    bend = (0.35 + 1.5 * velocity**2) * decay(count, fall_time * 0.45) + 0.12
    axis = 2 * np.pi * frequency * time_axis(count)
    body = np.sin(axis + bend * np.sin(axis + 0.3))
    warmth = 0.22 * np.sin(2 * axis) * decay(count, fall_time * 0.7)
    ratio = 14 if frequency < 420 else 7
    tine = 0.10 * velocity * np.sin(ratio * axis) * decay(count, 0.45)
    signal = (body + warmth) * decay(count, fall_time) + tine
    signal[samples(length) :] *= decay(count - samples(length), release)
    return both(fade_edges(saturate(0.7 * velocity * signal, 1.1), 0.003, 0.02))


def organ(frequency, length, velocity, rng):
    """Drawbars through a slowly turning speaker."""
    release = 0.07
    count = samples(length) + samples(release)
    axis = time_axis(count)
    turn = 2 * np.pi * (0.9 * axis + rng.random())
    drawbars = ((0.5, 0.75), (1, 1.0), (1.5, 0.45), (2, 0.55), (3, 0.28), (4, 0.20), (6, 0.08))
    out = np.zeros((2, count))
    for side, offset in enumerate((0.0, np.pi / 1.6)):
        wobble = 0.0011 * np.sin(turn + offset) / 0.9
        for ratio, level in drawbars:
            if frequency * ratio < 9_000:
                out[side] += level * np.sin(2 * np.pi * frequency * ratio * (axis + wobble / 2) + ratio)
        out[side] *= 1 + 0.16 * np.sin(turn + offset + 1)
    click = highpass(noise(samples(0.006), rng), 1500) * 0.05
    out[:, : len(click)] += click[: out.shape[1]]
    return fade_edges(0.35 * velocity * out, 0.006, release)


def celesta(frequency, length, velocity, rng):
    ratios, levels, falls = (
        (1, 3.0, 4.1, 9.3),
        (1, 0.12, 0.10 * velocity, 0.04 * velocity),
        (2.4, 0.9, 0.5, 0.15),
    )
    return bars(frequency, ratios, levels, falls, velocity, rng)


def bars(frequency, ratios, levels, falls, velocity, rng, knock: float = 0.0):
    """Anything struck that rings on by itself, whatever the length of the note."""
    scale = (440 / frequency) ** 0.35
    ring = min(4.0, falls[0] * scale)
    out = struck(
        [frequency * r for r in ratios], levels, [f * scale for f in falls], ring, rng, 0.3, shimmer=0.4
    )
    if knock:
        tap = bandpass(noise(samples(0.03), rng), 500, 2400) * decay(samples(0.03), 0.02)
        out[:, : len(tap)] += knock * tap
    return fade_edges(0.8 * velocity * out, 0.0015, 0.05)


def vibraphone(frequency, length, velocity, rng):
    scale = min(4.0, 3.2 * (330 / frequency) ** 0.4)
    held = min(max(length, 0.35), scale)
    partials = [frequency, frequency * 3.98, frequency * 9.9]
    out = struck(partials, (1, 0.16 * velocity, 0.05 * velocity), (scale, scale * 0.35, 0.2), held, rng, 0.35)
    motor = time_axis(out.shape[1]) * 4.6 + rng.random() * 0.2
    out *= 1 + 0.14 * np.sin(2 * np.pi * np.stack([motor, motor + 0.22]))
    return fade_edges(0.8 * velocity * out, 0.002, 0.03)


def marimba(frequency, length, velocity, rng):
    return bars(
        frequency,
        (1, 3.95, 9.2),
        (1, 0.22 * velocity, 0.08 * velocity),
        (0.9, 0.25, 0.08),
        velocity,
        rng,
        0.05,
    )


def kalimba(frequency, length, velocity, rng):
    return bars(
        frequency,
        (1, 2.02, 5.6, 8.9),
        (1, 0.10, 0.12 * velocity, 0.05),
        (1.5, 0.6, 0.12, 0.05),
        velocity,
        rng,
        0.07,
    )


def glockenspiel(frequency, length, velocity, rng):
    return bars(
        frequency, (1, 2.75, 5.4), (1, 0.18 * velocity, 0.07 * velocity), (2.2, 0.8, 0.3), 0.8 * velocity, rng
    )


def music_box(frequency, length, velocity, rng):
    return bars(
        frequency,
        (1, 2.0, 3.01, 6.1),
        (1, 0.18, 0.14, 0.06 * velocity),
        (1.7, 1.0, 0.5, 0.12),
        velocity,
        rng,
        0.03,
    )


# Strings that get plucked


def guitar(frequency, length, velocity, rng, brightness: float = 0.62, fall_time: float = 3.4):
    release = 0.12
    string = plucked(
        frequency,
        length + release,
        brightness * (0.75 + 0.3 * velocity),
        fall_time * (200 / frequency) ** 0.3,
        rng,
    )
    for resonance, gain in ((105, 3.5), (205, 3.0), (420, 1.5)):
        string = peaking(string, resonance, gain, 2.0)
    string = lowpass(string, 5_200)
    string[samples(length) :] *= decay(len(string) - samples(length), release)
    side = rng.uniform(-0.08, 0.08)
    out = np.stack([string * (1 - side), string * (1 + side)])
    return fade_edges(0.5 * velocity * out, 0.0008, 0.02)


def nylon_guitar(frequency, length, velocity, rng):
    return lowpass(guitar(frequency, length, velocity, rng, 0.34, 2.6), 3_600)


def muted_guitar(frequency, length, velocity, rng):
    """Clean electric, strings half stopped: the scratchy part in funk."""
    string = plucked(frequency, 0.35, 0.55 + 0.2 * velocity, min(0.6, 0.12 + length), rng, 0.12)
    string = peaking(highpass(string, 180), 1500, 4, 0.8)
    return fade_edges(both(0.5 * velocity * lowpass(string, 5_500)), 0.0008, 0.05)


def harp(frequency, length, velocity, rng):
    string = plucked(frequency, 2.4, 0.42, 2.6 * (300 / frequency) ** 0.4, rng, 0.45)
    side = np.clip(np.log2(frequency / 400) / 6, -0.3, 0.3)
    out = np.stack([string * (1 - side), string * (1 + side)])
    return fade_edges(0.5 * velocity * lowpass(out, 6_000), 0.001, 0.6)


def pizzicato(frequency, length, velocity, rng):
    out = np.zeros((2, samples(0.7)))
    for player in range(4):
        detuned = frequency * 2 ** (rng.uniform(-6, 6) / 1200)
        string = plucked(detuned, 0.68, 0.22, 0.55, rng, 0.3)
        start = samples(rng.uniform(0, 0.012))
        side = (-0.4, 0.4, -0.15, 0.15)[player]
        for channel, gain in enumerate((0.5 - side, 0.5 + side)):
            out[channel, start : start + len(string)] += gain * string[: out.shape[1] - start]
    return fade_edges(0.5 * velocity * lowpass(out, 3_200), 0.001, 0.1)


# Bass


def upright_bass(frequency, length, velocity, rng):
    release = 0.09
    orders = np.arange(1, 15)
    amplitudes = np.array(
        [1.0, 0.75, 0.42, 0.26, 0.16, 0.11, 0.08, 0.05, 0.04, 0.03, 0.02, 0.015, 0.01, 0.008]
    )
    amplitudes = amplitudes * (0.55 + 0.6 * velocity) ** (orders - 1).clip(0, 5)
    out = struck(
        orders * frequency * (1 + 0.00004 * orders**2),
        amplitudes,
        3.0 / (1 + 0.45 * (orders - 1)),
        length,
        rng,
        release,
    )
    finger = bandpass(noise(samples(0.025), rng), 300, 1_600) * decay(samples(0.025), 0.02)
    size = min(len(finger), out.shape[1])
    out[:, :size] += 0.05 * velocity * finger[:size]
    out[:] = out.mean(axis=0)
    return fade_edges(0.6 * velocity * out, 0.006, 0.02)


def electric_bass(frequency, length, velocity, rng):
    release = 0.05
    orders = np.arange(1, 26)
    amplitudes = np.exp(-orders * frequency / (500 + 1100 * velocity)) * (
        0.35 + np.abs(np.sin(np.pi * orders * 0.21))
    )
    out = struck(orders * frequency, amplitudes, 3.8 / (1 + 0.35 * (orders - 1)), length, rng, release).mean(
        axis=0
    )
    out = saturate(1.1 * velocity * out, 1.4)
    return fade_edges(both(0.5 * out), 0.004, 0.015)


def slap_bass(frequency, length, velocity, rng):
    body = electric_bass(frequency, length, velocity, rng)[0]
    snap = plucked(frequency, len(body) / SAMPLE_RATE, 0.8, 0.5, rng, 0.08)[: len(body)]
    snap = np.pad(snap, (0, len(body) - len(snap)))
    return fade_edges(both(body + 0.10 * velocity**2 * lowpass(highpass(snap, 700), 4_500)), 0.002, 0.015)


def sub_bass(frequency, length, velocity, rng):
    shape = envelope(length, 0.008, 1.5, 0.75, 0.08)
    wave = (
        sine(frequency, len(shape))
        + 0.22 * sine(2 * frequency, len(shape))
        + 0.07 * sine(3 * frequency, len(shape))
    )
    return both(0.6 * velocity * saturate(wave * shape, 0.9))


def synth_bass(frequency, length, velocity, rng, brightness: float = 1.0, resonance: float = 1.1):
    shape = envelope(length, 0.004, 0.5, 0.65, 0.06)
    count = len(shape)
    wave = oscillator(frequency, count, "saw") + 0.7 * oscillator(frequency * 1.003, count, "square", 0.3)
    cutoff = 160 + (500 + 1900 * velocity) * brightness * decay(count, 0.55)
    filtered = swept_lowpass(wave, cutoff, resonance) + 0.8 * sine(frequency, count)
    return both(0.35 * velocity * shape * saturate(filtered, 0.8))


def round_bass(frequency, length, velocity, rng):
    return synth_bass(frequency, length, velocity, rng, brightness=0.35, resonance=0.8)


def reese_bass(frequency, length, velocity, rng):
    """Two slightly detuned saws grinding against each other, kept dark, with a clean sub."""
    shape = envelope(length, 0.012, 2.0, 0.85, 0.07)
    count = len(shape)
    cutoff = 420 + 260 * np.sin(2 * np.pi * (0.35 * time_axis(count) + rng.random()))
    out = np.stack(
        [
            oscillator(frequency * 2 ** (cents / 1200), count, "saw", rng.random())
            + oscillator(frequency * 2 ** (-cents / 1200), count, "saw", rng.random())
            for cents in (11, 14)
        ]
    )
    out = highpass(swept_lowpass(out, cutoff, 1.0), 90) * 0.5 + sine(frequency, count)
    return 0.4 * velocity * shape * out


# Synths that hold a chord


def supersaw(
    frequency,
    length,
    velocity,
    rng,
    cutoff=2_600.0,
    attack=0.02,
    release=0.25,
    sweep=0.0,
    voices=6,
    detune=13.0,
):
    """A stack of detuned saws spread left to right under one filter."""
    shape = envelope(length, attack, 1.2, 0.8, release)
    count = len(shape)
    out = np.zeros((2, count))
    for voice in range(voices):
        place = 2 * voice / (voices - 1) - 1
        wave = oscillator(frequency * 2 ** (place * detune / 1200), count, "saw", rng.random())
        out[0] += wave * np.sqrt(0.5 - 0.42 * place)
        out[1] += wave * np.sqrt(0.5 + 0.42 * place)
    curve = cutoff * (0.7 + 0.5 * velocity) * (1 + sweep * decay(count, 0.5))
    return 0.25 * velocity * shape * swept_lowpass(out, curve, 0.75)


def warm_pad(frequency, length, velocity, rng):
    return supersaw(
        frequency, length, velocity, rng, cutoff=1_150, attack=0.5, release=0.9, voices=5, detune=9
    )


def bright_pad(frequency, length, velocity, rng):
    return supersaw(frequency, length, velocity, rng, cutoff=2_300, attack=0.25, release=0.7, detune=12)


def glass_pad(frequency, length, velocity, rng):
    """Soft sines that drift in and out of each other."""
    shape = envelope(length, 1.1, 3.0, 0.9, 1.8)
    axis = time_axis(len(shape))
    out = np.zeros((2, len(shape)))
    for ratio, level in ((1, 1.0), (2, 0.35), (3, 0.16), (4, 0.10), (6, 0.03)):
        if frequency * ratio > 7_000:
            continue
        for side in range(2):
            drift = 0.6 + 0.4 * np.sin(2 * np.pi * (rng.uniform(0.05, 0.22) * axis + rng.random()))
            cents = rng.uniform(-4, 4)
            out[side] += (
                level * drift * sine(frequency * ratio * 2 ** (cents / 1200), len(shape), rng.random())
            )
    return 0.4 * velocity * shape * out


def choir_pad(frequency, length, velocity, rng):
    """Saws through the resonances of an open "ooh"."""
    raw = supersaw(
        frequency, length, velocity, rng, cutoff=3_500, attack=0.45, release=0.8, voices=6, detune=17
    )
    vowel = (
        1.0 * bandpass(raw, 280, 520, 1)
        + 0.55 * bandpass(raw, 700, 1_050, 1)
        + 0.10 * bandpass(raw, 2_300, 3_000, 1)
    )
    return 1.6 * vowel


def strings(frequency, length, velocity, rng, attack: float = 0.16, cutoff: float = 2_700):
    """A section: every player has a slightly different pitch, vibrato and seat."""
    shape = envelope(length, attack, 3.0, 0.92, 0.35)
    count = len(shape)
    axis = time_axis(count)
    out = np.zeros((2, count))
    onset = np.clip(axis / 0.6, 0, 1)
    for _ in range(6):
        vibrato = 9 * onset * np.sin(2 * np.pi * (rng.uniform(4.9, 6.0) * axis + rng.random()))
        curve = frequency * 2 ** ((rng.uniform(-7, 7) + vibrato) / 1200)
        wave = oscillator(curve, count, "saw", rng.random())
        seat = rng.uniform(0.2, 0.8)
        out += wave * np.array([[np.sqrt(1 - seat)], [np.sqrt(seat)]])
    out = lowpass(out, cutoff * (0.6 + 0.6 * velocity), 1)
    out = peaking(peaking(lowpass(out, 6_500), 480, 2.0, 1.0), 2_600, -2.5, 0.9)
    return 0.2 * velocity * shape * out


def short_strings(frequency, length, velocity, rng):
    return strings(frequency, min(length, 0.22), velocity, rng, attack=0.03, cutoff=3_000)


def brass(frequency, length, velocity, rng, cutoff: float = 2_600, attack: float = 0.045):
    """A small section. It opens up as it gets louder, which is what makes brass brass."""
    shape = envelope(length, attack, 0.5, 0.75, 0.12)
    count = len(shape)
    axis = time_axis(count)
    out = np.zeros((2, count))
    for player in range(4):
        scoop = -35 * np.exp(-axis / 0.03)
        vibrato = 5 * np.clip((axis - 0.3) / 0.4, 0, 1) * np.sin(2 * np.pi * (5.1 * axis + rng.random()))
        curve = frequency * 2 ** ((rng.uniform(-6, 6) + scoop + vibrato) / 1200)
        seat = 0.2 + 0.2 * player
        out += oscillator(curve, count, "saw", rng.random()) * np.array(
            [[np.sqrt(1 - seat)], [np.sqrt(seat)]]
        )
    out = swept_lowpass(out, 250 + cutoff * velocity * smooth(shape, 0.03), 0.8)
    return 0.3 * velocity * shape * out


def horns(frequency, length, velocity, rng):
    return brass(frequency, length, velocity, rng, cutoff=1_250, attack=0.11)


def synth_brass(frequency, length, velocity, rng):
    return supersaw(
        frequency,
        length,
        velocity,
        rng,
        cutoff=1_500,
        attack=0.05,
        release=0.25,
        sweep=1.4,
        voices=4,
        detune=10,
    )


# Short synths


def pluck_synth(frequency, length, velocity, rng):
    return supersaw(
        frequency,
        min(length, 0.12),
        velocity,
        rng,
        cutoff=650,
        attack=0.003,
        release=0.35,
        sweep=5.0,
        voices=4,
        detune=8,
    )


def soft_stab(frequency, length, velocity, rng):
    return supersaw(
        frequency,
        length,
        velocity,
        rng,
        cutoff=900,
        attack=0.004,
        release=0.18,
        sweep=2.4,
        voices=4,
        detune=9,
    )


def house_piano(frequency, length, velocity, rng):
    return piano(frequency, length, min(1.0, velocity * 1.15), rng, release=0.12)


def bell_synth(frequency, length, velocity, rng):
    """Two-operator FM bell."""
    ring = min(3.5, 2.6 * (440 / frequency) ** 0.3)
    count = samples(ring)
    axis = 2 * np.pi * frequency * time_axis(count)
    bend = 1.6 * velocity * decay(count, ring * 0.5)
    out = np.stack([np.sin(axis + bend * np.sin(ratio * axis)) for ratio in (3.497, 3.503)])
    return fade_edges(0.45 * velocity * out * decay(count, ring), 0.002, 0.1)


def chip_pulse(frequency, length, velocity, rng, width: str = "pulse25"):
    """A console square: volume steps in sixteenths, no filter but the band limit."""
    release = 0.05
    count = samples(length) + samples(release)
    shape = 0.55 + 0.45 * decay(count, 0.6)
    shape = np.ceil(shape * 15) / 15
    shape[samples(length) :] *= 0.35
    wave = oscillator(frequency, count, width)
    return fade_edges(both(0.4 * velocity * shape * lowpass(wave, 9_000, 1)), 0.002, 0.012)


def chip_square(frequency, length, velocity, rng):
    return chip_pulse(frequency, length, velocity, rng, "square")


def chip_thin(frequency, length, velocity, rng):
    return chip_pulse(frequency, length, velocity, rng, "pulse12")


def chip_triangle(frequency, length, velocity, rng):
    """The stepped triangle those consoles used for bass."""
    count = samples(length)
    wave = np.round(oscillator(frequency, count, "triangle") * 5.3) / 5.3
    return fade_edges(both(0.6 * velocity * lowpass(wave, 5_000, 1)), 0.002, 0.008)


# Instruments that play a whole line


@dataclass(frozen=True)
class LineInstrument:
    """Plays `(start, length, frequency, velocity)` notes in seconds as one voice."""

    render: Callable


def line_instrument(
    shapes: tuple[tuple[str, float, float], ...],
    cutoff: float,
    attack: float = 0.03,
    release: float = 0.08,
    glide: float = 0.03,
    vibrato_cents: float = 12.0,
    vibrato_hertz: float = 5.2,
    breath: float = 0.0,
    brightness: float = 1.0,
    resonance: float = 0.8,
) -> LineInstrument:
    """`shapes` are (wave, frequency ratio, level). The filter opens with the volume by `brightness`."""

    def render(notes: list[tuple[float, float, float, float]], count: int, rng) -> np.ndarray:
        pitch = np.zeros(count)
        level = np.zeros(count)
        sway = np.zeros(count)
        previous_end = -1.0
        jumps = []
        for index, (start, length, frequency, velocity) in enumerate(notes):
            first = samples(start) if start > 0 else 0
            # The pitch stays on the last note through the gap, so releases don't slide away.
            following = notes[index + 1][0] if index + 1 < len(notes) else count / SAMPLE_RATE
            pitch[first : samples(following)] = np.log2(frequency)
            if index == 0:
                pitch[:first] = np.log2(frequency)
            elif start - previous_end > 0.05:
                jumps.append(first)
            last = min(count, samples(start + length))
            level[first:last] = velocity
            dip = min(samples(0.03), last - first)
            level[first : first + dip] *= 0.55
            onset = time_axis(last - first)
            sway[first:last] = np.clip((onset - 0.22) / 0.35, 0, 1)
            previous_end = start + length
        gliding = smooth(pitch, glide)
        for first in jumps:
            # A new phrase starts on its own pitch instead of sliding up from the last one.
            half = samples(glide)
            gliding[max(0, first - half) : first] = pitch[max(0, first - half) : first]
            gliding[first : first + half] = pitch[min(first + half, count - 1)]
        volume = smooth(level, attack * 2) * 0.6 + smooth(level, (attack + release) * 2) * 0.4
        drift = smooth(rng.standard_normal(count // 2000 + 2).repeat(2000)[:count], 0.4) * 6
        wobble = vibrato_cents * smooth(sway, 0.1) * np.sin(2 * np.pi * vibrato_hertz * time_axis(count))
        frequency = 2 ** (gliding + (wobble + drift) / 1200)
        out = np.zeros((2, count))
        for shape, ratio, gain in shapes:
            for side, cents in enumerate((-3.5, 3.5)):
                out[side] += gain * oscillator(
                    frequency * ratio * 2 ** (cents / 1200), count, shape, rng.random()
                )
        out = 0.7 * out + 0.3 * out[::-1]
        out = swept_lowpass(out, cutoff * (1 - brightness + brightness * 1.4 * volume), resonance)
        if breath:
            out += breath * bandpass(noise(count, rng), 1_200, 5_000, 1) * (0.6 + 0.4 * sway)
        return 0.5 * out * volume

    return LineInstrument(render)


flute = line_instrument(
    (("triangle", 1, 1.0), ("triangle", 2, 0.16)),
    3_200,
    0.045,
    0.1,
    0.03,
    14,
    5.0,
    breath=0.06,
    brightness=0.5,
)
clarinet = line_instrument(
    (("square", 1, 1.0), ("saw", 1, 0.12)), 1_900, 0.03, 0.08, 0.025, 7, 4.8, breath=0.012, brightness=0.6
)
oboe = line_instrument((("pulse20", 1, 1.0),), 3_000, 0.03, 0.08, 0.03, 12, 5.3, brightness=0.5)
trumpet = line_instrument((("saw", 1, 1.0),), 2_600, 0.03, 0.07, 0.03, 12, 5.4, breath=0.008, brightness=0.8)
flugelhorn = line_instrument(
    (("saw", 1, 1.0),), 1_250, 0.045, 0.11, 0.045, 11, 5.0, breath=0.012, brightness=0.6
)
solo_cello = line_instrument((("saw", 1, 1.0),), 1_700, 0.08, 0.16, 0.06, 16, 5.3, brightness=0.45)
solo_violin = line_instrument((("saw", 1, 1.0),), 3_000, 0.07, 0.14, 0.05, 18, 5.6, brightness=0.45)
whistle = line_instrument(
    (("triangle", 1, 1.0),), 5_000, 0.05, 0.1, 0.07, 16, 5.4, breath=0.02, brightness=0.2
)
soft_lead = line_instrument(
    (("triangle", 1, 1.0), ("saw", 1, 0.25)), 2_200, 0.02, 0.12, 0.06, 14, 5.0, brightness=0.4
)
saw_lead = line_instrument(
    (("saw", 1, 1.0), ("saw", 1.004, 0.7)), 2_900, 0.012, 0.14, 0.06, 15, 5.4, brightness=0.45
)
square_lead = line_instrument(
    (("square", 1, 1.0), ("saw", 0.5, 0.25)), 2_300, 0.012, 0.12, 0.05, 14, 5.6, brightness=0.45
)
talking_lead = line_instrument(
    (("saw", 1, 1.0), ("square", 1, 0.5)), 1_500, 0.012, 0.06, 0.07, 18, 5.8, brightness=0.9, resonance=2.6
)
chip_lead = line_instrument((("pulse25", 1, 1.0),), 8_000, 0.004, 0.02, 0.012, 16, 6.2, brightness=0.0)
chip_square_lead = line_instrument((("square", 1, 1.0),), 7_000, 0.004, 0.02, 0.012, 16, 6.2, brightness=0.0)


# Air


def sea(frequency, length, velocity, rng):
    """A wave rolling in and out. The pitch doesn't matter."""
    count = samples(length)
    swell = np.sin(np.pi * np.linspace(0, 1, count) ** 0.8) ** 2
    foam = np.stack([bandpass(noise(count, rng), 180, 1_100, 1) for _ in range(2)])
    spray = np.stack([bandpass(noise(count, rng), 1_500, 5_000, 1) for _ in range(2)])
    return 0.3 * velocity * swell * (foam + 0.35 * swell * spray)


def accordion(frequency, length, velocity, rng):
    """Three reeds, two of them tuned a hair off on purpose."""
    shape = envelope(length, 0.05, 3.0, 0.92, 0.08)
    count = len(shape)
    out = np.zeros((2, count))
    for cents, left, right in ((-9, 0.8, 0.4), (0, 0.6, 0.6), (10, 0.4, 0.8)):
        reed = oscillator(frequency * 2 ** (cents / 1200), count, "pulse30", rng.random())
        out += reed * np.array([[left], [right]])
    return 0.3 * velocity * shape * lowpass(out, 2_600)
