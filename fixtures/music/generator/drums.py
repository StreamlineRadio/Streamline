"""Drum sounds. Every drum is `(velocity, rng) -> stereo`; a kit is a dictionary of them by name."""

from functools import partial

import numpy as np

from synth import (
    bandpass,
    decay,
    fade_edges,
    highpass,
    lowpass,
    noise,
    oscillator,
    plucked,
    samples,
    saturate,
    sine,
    struck,
    time_axis,
)


def placed(signal: np.ndarray, side: float = 0.0) -> np.ndarray:
    """`side` runs from -1 (left) to 1 (right)."""
    angle = (side + 1) * np.pi / 4
    return np.stack([signal * np.cos(angle), signal * np.sin(angle)]) * np.sqrt(2)


def kick(velocity, rng, pitch=48, punch=110, fall=0.38, click=0.12, drive=1.2):
    count = samples(fall * 1.3)
    axis = time_axis(count)
    curve = pitch + punch * np.exp(-axis / 0.022) + 0.25 * punch * np.exp(-axis / 0.075)
    body = sine(curve, count, 0.0) * decay(count, fall)
    tap = bandpass(noise(samples(0.012), rng), 1_200, 4_500) * decay(samples(0.012), 0.009)
    body[: len(tap)] += click * velocity * tap
    return placed(fade_edges(velocity * saturate(body, drive), 0.0008, 0.03))


def snare(velocity, rng, pitch=185, tone=0.55, fall=0.19, top=7_500, body_fall=0.12):
    count = samples(fall * 1.4)
    axis = time_axis(count)
    drum = sine(pitch * (1 + 0.35 * np.exp(-axis / 0.012)), count) + 0.6 * sine(pitch * 1.72, count, 0.2)
    rattle = lowpass(highpass(noise(count, rng), 900), top, 2) * decay(count, fall)
    out = tone * drum * decay(count, body_fall) + 0.55 * rattle
    return placed(fade_edges(velocity * saturate(out, 1.1), 0.0008, 0.02))


def rim(velocity, rng, pitch=820):
    count = samples(0.09)
    wood = sine(pitch, count) * decay(count, 0.05) + 0.6 * sine(pitch * 2.13, count) * decay(count, 0.025)
    wood += 0.25 * bandpass(noise(count, rng), 1_500, 5_000) * decay(count, 0.012)
    return placed(fade_edges(0.6 * velocity * wood, 0.0006, 0.02), 0.15)


def clap(velocity, rng, fall=0.2):
    count = samples(fall * 1.5)
    axis = time_axis(count)
    hands = np.zeros(count)
    for offset in (0.0, 0.011, 0.021):
        hands += (axis >= offset) * np.exp(-np.clip(axis - offset, 0, None) / 0.006)
    hands += 0.7 * (axis >= 0.029) * np.exp(-np.clip(axis - 0.029, 0, None) / (fall / 5))
    out = np.stack([bandpass(noise(count, rng), 750, 4_200) * hands for _ in range(2)])
    return fade_edges(0.7 * velocity * (0.7 * out + 0.3 * out[::-1]), 0.0008, 0.03)


def metal(count, rng, bright):
    ratios = (2.05, 3.04, 3.69, 5.22, 5.40, 8.0)
    ring = sum(oscillator(100 * bright * ratio, count, "square", rng.random()) for ratio in ratios)
    return highpass(ring, 6_000, 4)


def hat(velocity, rng, fall=0.055, bright=8.0, top=11_000):
    count = samples(fall * 1.6)
    out = 0.35 * metal(count, rng, bright) + 0.8 * highpass(noise(count, rng), 6_500, 3)
    return placed(
        fade_edges(
            0.4 * velocity * lowpass(out, top, 2) * decay(count, fall * (0.7 + 0.5 * velocity)), 0.0012, 0.01
        ),
        0.22,
    )


def shaker(velocity, rng, fall=0.075, side=-0.35):
    count = samples(fall * 1.8)
    swell = np.minimum(1, time_axis(count) / 0.018)
    out = bandpass(noise(count, rng), 4_500, 9_500) * swell * decay(count, fall)
    return placed(fade_edges(0.4 * velocity * out, 0.004, 0.02), side)


def tambourine(velocity, rng):
    count = samples(0.24)
    jingles = sum(sine(f, count, rng.random()) for f in (6_120, 7_340, 8_190, 9_430)) * 0.3
    out = (jingles + bandpass(noise(count, rng), 5_500, 10_500)) * (
        0.6 * decay(count, 0.05) + 0.4 * decay(count, 0.2)
    )
    return placed(fade_edges(0.3 * velocity * out, 0.002, 0.04), -0.3)


def ride(velocity, rng, fall=1.5):
    count = samples(fall)
    ping = sum(sine(f, count, rng.random()) for f in (3_120, 4_470, 5_330)) * decay(count, 0.35)
    wash = lowpass(0.25 * metal(count, rng, 6.2) + 0.5 * highpass(noise(count, rng), 5_000), 10_000) * decay(
        count, fall
    )
    return placed(fade_edges(0.25 * velocity * (0.35 * ping + 0.6 * wash), 0.0015, 0.2), 0.3)


def crash(velocity, rng, fall=2.8):
    count = samples(fall)
    out = np.stack(
        [
            0.2 * metal(count, rng, 5.1 + side) + 0.6 * bandpass(noise(count, rng), 2_500, 10_000)
            for side in (0, 0.13)
        ]
    )
    return fade_edges(0.3 * velocity * lowpass(out, 9_500) * decay(count, fall), 0.004, 0.3)


def tom(velocity, rng, pitch=110, side=0.0, fall=0.45):
    count = samples(fall * 1.3)
    curve = pitch * (1 + 0.5 * np.exp(-time_axis(count) / 0.03))
    out = sine(curve, count) * decay(count, fall) + 0.3 * sine(curve * 1.55, count) * decay(count, fall * 0.4)
    out += 0.12 * lowpass(noise(count, rng), 2_500) * decay(count, 0.04)
    return placed(fade_edges(0.8 * velocity * out, 0.001, 0.04), side)


def conga(velocity, rng, pitch=210, side=-0.3):
    count = samples(0.32)
    curve = pitch * (1 + 0.12 * np.exp(-time_axis(count) / 0.015))
    out = sine(curve, count) * decay(count, 0.26) + 0.35 * sine(curve * 2.3, count) * decay(count, 0.06)
    out += 0.2 * bandpass(noise(count, rng), 900, 3_000) * decay(count, 0.015)
    return placed(fade_edges(0.7 * velocity * out, 0.001, 0.04), side)


def brush_tap(velocity, rng):
    count = samples(0.22)
    out = bandpass(noise(count, rng), 900, 6_000) * decay(count, 0.16) + 0.25 * sine(195, count) * decay(
        count, 0.08
    )
    return placed(fade_edges(0.45 * velocity * out, 0.003, 0.03), -0.1)


def brush_sweep(velocity, rng, length=0.42):
    count = samples(length)
    swell = np.sin(np.pi * np.linspace(0, 1, count)) ** 1.4
    return placed(0.16 * velocity * bandpass(noise(count, rng), 1_400, 5_500) * swell, -0.15)


def finger_snap(velocity, rng):
    count = samples(0.14)
    out = bandpass(noise(count, rng), 1_500, 3_800) * decay(count, 0.05) + 0.3 * sine(2_050, count) * decay(
        count, 0.03
    )
    return placed(fade_edges(0.6 * velocity * out, 0.001, 0.02), 0.1)


def cowbell(velocity, rng):
    count = samples(0.28)
    out = (oscillator(562, count, "square") + 0.8 * oscillator(845, count, "square")) * decay(count, 0.2)
    return placed(fade_edges(0.2 * velocity * bandpass(out, 500, 3_500), 0.001, 0.03), 0.35)


def triangle_bell(velocity, rng):
    out = struck((4_160, 6_480, 8_900), (1, 0.5, 0.25), (1.8, 1.2, 0.7), 1.6, rng, 0.2)
    return 0.12 * velocity * fade_edges(out, 0.002, 0.2)


def timpani(velocity, rng, pitch=73.4):
    ratios, levels = (1.0, 1.5, 1.98, 2.44), (1.0, 0.5, 0.25, 0.1)
    out = struck([pitch * r for r in ratios], levels, (1.8, 1.1, 0.7, 0.4), 1.6, rng, 0.3)
    count = samples(0.05)
    out[:, :count] += 0.25 * lowpass(noise(count, rng), 700) * decay(count, 0.04)
    return fade_edges(0.8 * velocity * out, 0.003, 0.2)


def orchestral_drum(velocity, rng):
    count = samples(1.6)
    curve = 52 + 26 * np.exp(-time_axis(count) / 0.05)
    out = sine(curve, count) * decay(count, 1.1) + 0.3 * lowpass(noise(count, rng), 320) * decay(count, 0.3)
    return placed(fade_edges(0.8 * velocity * out, 0.004, 0.2))


def cymbal_swell(velocity, rng, length=2.2):
    count = samples(length)
    rise = np.linspace(0, 1, count) ** 2.6
    out = np.stack([bandpass(noise(count, rng), 2_500, 9_000) for _ in range(2)])
    return fade_edges(0.25 * velocity * out * rise, 0.05, 0.12)


def noise_riser(velocity, rng, length=3.6):
    count = samples(length)
    rise = np.linspace(0, 1, count)
    out = np.stack([noise(count, rng) for _ in range(2)])
    out = bandpass(out, 700, 5_500, 1) * rise**2
    return fade_edges(0.2 * velocity * out, 0.1, 0.05)


def chip_noise(velocity, rng, fall=0.09, step=3):
    """A held random level, the way consoles made their hiss."""
    count = samples(fall * 1.4)
    held = np.repeat(rng.choice([-1.0, 1.0], count // step + 1), step)[:count]
    return placed(fade_edges(0.35 * velocity * lowpass(held, 9_000) * decay(count, fall), 0.0008, 0.01))


def chip_kick(velocity, rng):
    count = samples(0.13)
    curve = 55 + 260 * np.exp(-time_axis(count) / 0.02)
    return placed(
        fade_edges(0.8 * velocity * oscillator(curve, count, "triangle") * decay(count, 0.16), 0.001, 0.02)
    )


def wood_block(velocity, rng, pitch=640, side=0.3):
    string = plucked(pitch, 0.12, 0.3, 0.06, rng, 0.4) + 1.5 * sine(pitch, samples(0.12)) * decay(
        samples(0.12), 0.07
    )
    return placed(fade_edges(0.4 * velocity * string, 0.001, 0.02), side)


TOMS = {
    "high_tom": partial(tom, pitch=165, side=-0.35),
    "mid_tom": partial(tom, pitch=122, side=0.05),
    "low_tom": partial(tom, pitch=84, side=0.4),
}
COMMON = {
    **TOMS,
    "rim": rim,
    "clap": clap,
    "snap": finger_snap,
    "shaker": shaker,
    "tambourine": tambourine,
    "ride": ride,
    "crash": crash,
    "conga": conga,
    "low_conga": partial(conga, pitch=158, side=-0.45),
    "cowbell": cowbell,
    "block": wood_block,
    "riser": noise_riser,
    "swell": cymbal_swell,
}
KITS = {
    "dusty": COMMON
    | {
        "kick": partial(kick, pitch=52, punch=70, fall=0.26, click=0.04, drive=1.8),
        "snare": partial(snare, pitch=172, tone=0.6, fall=0.15, top=4_800),
        "hat": partial(hat, fall=0.04, top=7_500),
        "open_hat": partial(hat, fall=0.22, top=7_000),
    },
    "house": COMMON
    | {
        "kick": partial(kick, pitch=47, punch=125, fall=0.34, click=0.10, drive=1.6),
        "snare": partial(snare, pitch=200, fall=0.14),
        "hat": partial(hat, fall=0.045),
        "open_hat": partial(hat, fall=0.20),
    },
    "studio": COMMON
    | {
        "kick": partial(kick, pitch=56, punch=85, fall=0.24, click=0.16, drive=1.3),
        "snare": partial(snare, pitch=196, tone=0.6, fall=0.17, top=8_500),
        "hat": partial(hat, fall=0.05, bright=8.6),
        "open_hat": partial(hat, fall=0.28, bright=8.6),
    },
    "eighties": COMMON
    | {
        "kick": partial(kick, pitch=50, punch=100, fall=0.30, click=0.14, drive=1.5),
        "snare": partial(snare, pitch=178, tone=0.7, fall=0.34, top=7_000, body_fall=0.2),
        "hat": partial(hat, fall=0.05, bright=8.8),
        "open_hat": partial(hat, fall=0.24, bright=8.8),
    },
    "breaks": COMMON
    | {
        "kick": partial(kick, pitch=54, punch=115, fall=0.20, click=0.16, drive=1.7),
        "snare": partial(snare, pitch=215, tone=0.6, fall=0.16, top=9_000, body_fall=0.09),
        "hat": partial(hat, fall=0.04, bright=9.0),
        "open_hat": partial(hat, fall=0.18, bright=9.0),
    },
    "jazz": COMMON
    | {
        "kick": partial(kick, pitch=62, punch=45, fall=0.24, click=0.05, drive=1.1),
        "snare": brush_tap,
        "sweep": brush_sweep,
        "stick": partial(snare, pitch=208, tone=0.45, fall=0.15, top=7_000),
        "hat": partial(hat, fall=0.06, top=8_500),
    },
    "chip": {
        "kick": chip_kick,
        "snare": partial(chip_noise, fall=0.12, step=5),
        "hat": partial(chip_noise, fall=0.03, step=2),
        "open_hat": partial(chip_noise, fall=0.12, step=2),
        "crash": partial(chip_noise, fall=0.7, step=4),
    },
    "orchestra": COMMON
    | {
        "timpani": timpani,
        "drum": orchestral_drum,
        "snare": partial(snare, pitch=190, tone=0.3, fall=0.16, top=6_500),
        "triangle": triangle_bell,
    },
}
