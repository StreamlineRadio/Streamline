"""What happens to the sound after the notes: rooms, echoes, tape, dynamics and the final level."""

from functools import cache

import numpy as np
from scipy.ndimage import maximum_filter1d, uniform_filter1d
from scipy.signal import fftconvolve, firwin2, lfilter, resample_poly

from synth import SAMPLE_RATE, bandpass, highpass, lowpass, noise, samples, smooth, time_axis

ROOMS = {
    "room": (0.5, 0.008),
    "studio": (0.9, 0.014),
    "plate": (1.6, 0.012),
    "hall": (2.4, 0.026),
    "cathedral": (4.6, 0.040),
}
LOUDNESS_BLOCK = 0.4


@cache
def room_response(name: str) -> np.ndarray:
    """Noise that dies away faster at the top than at the bottom, a little different per ear."""
    fall_time, gap = ROOMS[name]
    rng = np.random.default_rng(len(name) * 101)
    count = samples(fall_time * 1.1)
    axis = time_axis(count)
    response = np.zeros((2, count))
    for low, high, share in ((180, 500, 1.0), (500, 1_500, 0.9), (1_500, 4_000, 0.6), (4_000, 8_000, 0.35)):
        for side in range(2):
            band = bandpass(noise(count, rng), low, high)
            response[side] += band * np.exp(-6.908 * axis / (fall_time * share)) * (0.5 + 0.5 * share)
    response *= np.minimum(1, axis / 0.012) ** 0.5
    for reflection in range(9):
        at = samples(0.004 + 0.05 * rng.random())
        response[:, at] += rng.uniform(-1, 1, 2) * (6 - 0.5 * reflection)
    response = np.pad(response, ((0, 0), (samples(gap), 0)))
    return response / np.sqrt(np.sum(response**2) / 2)


def reverb(signal: np.ndarray, room: str) -> np.ndarray:
    source = highpass(signal, 220)
    return np.stack(
        [fftconvolve(source[side], room_response(room)[side])[: signal.shape[1]] for side in range(2)]
    )


def echo(signal: np.ndarray, seconds: float, feedback: float = 0.42, repeats: int = 6) -> np.ndarray:
    """Repeats that bounce between the sides and get darker each time."""
    out = np.zeros_like(signal)
    tap = lowpass(highpass(0.5 * (signal + signal[::-1]), 250), 4_200)
    for repeat in range(1, repeats + 1):
        shift = samples(seconds * repeat)
        if shift >= signal.shape[1]:
            break
        gain = feedback ** (repeat - 1)
        near, far = (0, 1) if repeat % 2 else (1, 0)
        out[near, shift:] += gain * tap[near, :-shift]
        out[far, shift:] += 0.3 * gain * tap[far, :-shift]
        tap = lowpass(tap, 3_600, 1)
    return out


def read_at(signal: np.ndarray, position: np.ndarray) -> np.ndarray:
    position = np.clip(position, 0, signal.shape[-1] - 2)
    index = position.astype(np.int64)
    fraction = position - index
    return signal[..., index] * (1 - fraction) + signal[..., index + 1] * fraction


def chorus(signal: np.ndarray, depth: float = 0.0022, hertz: float = 0.6, mix: float = 0.45) -> np.ndarray:
    axis = np.arange(signal.shape[1])
    out = signal.astype(np.float64)
    for side in range(2):
        sweep = np.sin(2 * np.pi * hertz * axis / SAMPLE_RATE + side * np.pi / 2)
        out[side] += mix * read_at(signal[side], axis - SAMPLE_RATE * (0.009 + depth * sweep))
    return out / (1 + 0.5 * mix)


def tremolo(signal: np.ndarray, hertz: float, depth: float = 0.35) -> np.ndarray:
    """Moves the sound from side to side, like the panner in an electric piano."""
    sweep = np.sin(2 * np.pi * hertz * time_axis(signal.shape[1]))
    return signal * np.stack([1 + depth * sweep, 1 - depth * sweep])


def tape(signal: np.ndarray, rng, wear: float = 1.0) -> np.ndarray:
    """Slow wow, faster flutter, softened peaks and a dull top."""
    count = signal.shape[1]
    axis = time_axis(count)
    drift = smooth(np.repeat(rng.standard_normal(count // 24_000 + 2), 24_000)[:count], 0.9)
    offset = (
        0.0011 * np.sin(2 * np.pi * 0.55 * axis) + 0.0008 * drift + 0.00004 * np.sin(2 * np.pi * 6.3 * axis)
    )
    moved = read_at(signal, np.arange(count) + SAMPLE_RATE * wear * offset)
    peak = np.max(np.abs(moved)) + 1e-9
    return lowpass(np.tanh(moved / peak * 1.6) * peak / 1.6, 9_500 - 2_500 * wear, 1)


def vinyl(count: int, rng, level: float = 0.004) -> np.ndarray:
    """Hiss and small ticks."""
    hiss = np.stack([lowpass(highpass(noise(count, rng), 400), 5_000, 1) for _ in range(2)]) * 0.35
    ticks = np.zeros((2, count))
    for at in rng.integers(0, count, round(count / SAMPLE_RATE * 5)):
        ticks[:, at] += rng.uniform(5, 26) * rng.uniform(0.3, 1.0, 2) * rng.choice([-1, 1])
    return level * (hiss + bandpass(ticks, 700, 5_500, 1))


def ducking(hits: list[float], count: int, depth: float, recovery: float) -> np.ndarray:
    """The gain that makes room for every kick and swells back after it."""
    gain = np.ones(count)
    shape_count = samples(recovery)
    ramp = np.arange(shape_count) / shape_count
    shape = 1 - depth * (0.5 + 0.5 * np.cos(np.pi * ramp))
    for hit in hits:
        start = samples(hit) if hit > 0 else 0
        stop = min(count, start + shape_count)
        if start < count:
            gain[start:stop] = np.minimum(gain[start:stop], shape[: stop - start])
    return smooth(gain, 0.008)


def k_weighted(signal: np.ndarray) -> np.ndarray:
    """The two filters of ITU-R BS.1770, with its coefficients for 48 kHz."""
    shelved = lfilter(
        (1.53512485958697, -2.69169618940638, 1.19839281085285),
        (1.0, -1.69065929318241, 0.73248077421585),
        signal,
        axis=-1,
    )
    return lfilter((1.0, -2.0, 1.0), (1.0, -1.99004745483398, 0.99007225036621), shelved, axis=-1)


def loudness(signal: np.ndarray) -> float:
    """Integrated loudness in LUFS, with both gates of EBU R128."""
    power = np.sum(k_weighted(signal) ** 2, axis=0)
    size, hop = samples(LOUDNESS_BLOCK), samples(LOUDNESS_BLOCK / 4)
    total = np.concatenate([[0.0], np.cumsum(power)])
    starts = np.arange(0, max(1, len(power) - size + 1), hop)
    blocks = (total[np.minimum(starts + size, len(power))] - total[starts]) / size
    blocks = blocks[blocks > 10 ** ((-70 + 0.691) / 10)]
    if not len(blocks):
        return -70.0
    gate = np.mean(blocks) / 10
    return -0.691 + 10 * np.log10(np.mean(blocks[blocks > gate]))


def decibels(gain_db: float) -> float:
    return 10 ** (gain_db / 20)


BANDS = np.array([31.5, 63, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, 14_000])


def band_levels(signal: np.ndarray) -> np.ndarray:
    """The average level per octave in dB, relative to the whole."""
    size = 8_192
    usable = signal.shape[1] // size * size
    frames = signal[:, :usable].reshape(2, -1, size) * np.hanning(size)
    power = np.mean(np.abs(np.fft.rfft(frames)) ** 2, axis=(0, 1))
    frequencies = np.fft.rfftfreq(size, 1 / SAMPLE_RATE)
    levels = [power[(frequencies >= f / np.sqrt(2)) & (frequencies < f * np.sqrt(2))].sum() for f in BANDS]
    return 10 * np.log10(np.array(levels) / power.sum() + 1e-9)


# Octave levels of a mix that sounds balanced: full below, falling gently towards the top.
BALANCES = {
    "club": (-14, -5.5, -6, -9, -10.5, -12.5, -15.5, -19, -23, -30),
    "warm": (-22, -8.5, -6, -6.5, -8.5, -12, -17, -23, -30, -40),
    "natural": (-26, -11, -7, -6.5, -7.5, -10, -14, -19, -25, -34),
    "airy": (-24, -10, -7.5, -7, -7.5, -10, -15, -21, -27, -36),
}


def balanced(signal: np.ndarray, balance: str, strength: float = 0.55, limit: float = 5.0) -> np.ndarray:
    """A gentle EQ that moves a mix part of the way towards a target balance."""
    gains = np.clip((np.array(BALANCES[balance]) - band_levels(signal)) * strength, -limit, limit)
    gains[0] = min(gains[0], 0)
    gains[-1] = min(gains[-1], 2)
    frequencies = np.concatenate([[0], BANDS, [SAMPLE_RATE / 2]])
    curve = np.interp(
        np.linspace(0, 1, 513), np.linspace(0, 1, len(frequencies)), [gains[0], *gains, gains[-1]]
    )
    grid = np.interp(np.linspace(0, 1, 513), np.linspace(0, 1, len(frequencies)), frequencies)
    response = firwin2(2_049, grid, 10 ** (curve / 20), fs=SAMPLE_RATE)
    return np.stack([fftconvolve(channel, response, mode="same") for channel in signal])


def compressed(
    signal: np.ndarray, threshold: float, ratio: float = 2.0, attack: float = 0.02, release: float = 0.22
) -> np.ndarray:
    """A slow bus compressor that glues the parts together. The threshold is in dB below full scale."""
    hop = 240
    power = np.max(uniform_filter1d(signal**2, hop * 4, axis=1), axis=0)[::hop]
    over = np.maximum(0, 10 * np.log10(power + 1e-12) - threshold) * (1 - 1 / ratio)
    rising, falling = np.exp(-hop / SAMPLE_RATE / attack), np.exp(-hop / SAMPLE_RATE / release)
    reduction, current = np.empty_like(over), 0.0
    for index, wanted in enumerate(over):
        pace = rising if wanted > current else falling
        current = wanted + (current - wanted) * pace
        reduction[index] = current
    axis = np.arange(signal.shape[1]) / hop
    return signal * decibels(-np.interp(axis, np.arange(len(reduction)), reduction))


def true_peak_db(signal: np.ndarray) -> float:
    """The highest peak, looking between the samples too."""
    return 20 * np.log10(max(np.abs(resample_poly(channel, 4, 1)).max() for channel in signal))


def limited(signal: np.ndarray, ceiling_db: float) -> np.ndarray:
    """Turns peaks down just before they arrive. Looks between the samples too (true peak)."""
    ceiling = decibels(ceiling_db)
    peaks = np.zeros(signal.shape[1])
    for channel in signal:
        between = np.abs(resample_poly(channel, 4, 1)).reshape(-1, 4).max(axis=1)
        peaks = np.maximum(peaks, between[: len(peaks)])
    if peaks.max() <= ceiling:
        return signal
    window = samples(0.005) | 1
    needed = maximum_filter1d(np.maximum(1.0, peaks / ceiling), window * 2 + 1)
    held = maximum_filter1d(needed, samples(0.03))
    blend = np.maximum(needed, smooth(held, 0.06))
    return signal / uniform_filter1d(blend, window)


def mastered(
    signal: np.ndarray, target: float, balance: str, ceiling_db: float = -2.0, glue: float = 1.0
) -> np.ndarray:
    """Rumble filter, balance, glue, then up to the target loudness under the ceiling."""
    out = balanced(highpass(signal, 27), balance)
    out *= decibels(-18 - loudness(out))
    if glue:
        out = compressed(out, threshold=-17, ratio=1 + 0.8 * glue)
    for _ in range(4):
        out *= decibels(target - loudness(out))
        out = limited(out, ceiling_db)
        if abs(loudness(out) - target) < 0.15:
            break
    return out
