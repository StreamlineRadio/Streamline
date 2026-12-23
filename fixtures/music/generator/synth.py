"""The building blocks of every sound: oscillators, envelopes, filters, struck and plucked models."""

from functools import cache

import numpy as np
from scipy.signal import butter, fftconvolve, lfilter, sosfilt

SAMPLE_RATE = 48_000
TABLE_SIZE = 4096
# Harmonics stop here, so nothing aliases and the top stays soft.
HIGHEST_PARTIAL = 15_000
FILTER_BLOCK = 96


def samples(seconds: float) -> int:
    return max(1, round(seconds * SAMPLE_RATE))


def time_axis(count: int) -> np.ndarray:
    return np.arange(count) / SAMPLE_RATE


def decay(count: int, fall_time: float) -> np.ndarray:
    """An exponential that is 60 dB down after `fall_time` seconds."""
    return np.exp(-6.908 * time_axis(count) / fall_time)


def fade_edges(signal: np.ndarray, attack: float, release: float) -> np.ndarray:
    """Raised-cosine edges, in place."""
    count = signal.shape[-1]
    attack_count, release_count = min(samples(attack), count), min(samples(release), count)
    signal[..., :attack_count] *= 0.5 - 0.5 * np.cos(np.pi * np.arange(attack_count) / attack_count)
    signal[..., count - release_count :] *= 0.5 + 0.5 * np.cos(
        np.pi * np.arange(1, release_count + 1) / release_count
    )
    return signal


def envelope(length: float, attack: float, fall: float, sustain: float, release: float) -> np.ndarray:
    """Attack, exponential fall to `sustain`, then an exponential release after `length` seconds."""
    held, tail = samples(length), samples(release)
    shape = sustain + (1 - sustain) * decay(held + tail, fall * 2.5)
    rise = min(samples(attack), held + tail)
    shape[:rise] *= 0.5 - 0.5 * np.cos(np.pi * np.arange(rise) / rise)
    shape[held:] *= decay(tail, release)
    return fade_edges(shape, 0.0005, min(0.01, release))


@cache
def wavetable(shape: str, harmonics: int) -> np.ndarray:
    orders = np.arange(1, harmonics + 1)
    # Lanczos factors round off the edge where the harmonics stop.
    smoothing = np.sinc(orders / (harmonics + 1))
    if shape == "saw":
        amplitudes, phases = 1 / orders, np.zeros(harmonics)
    elif shape == "square":
        amplitudes, phases = (orders % 2) / orders, np.zeros(harmonics)
    elif shape == "triangle":
        amplitudes, phases = (orders % 2) / orders**2, (orders // 2 % 2) * np.pi
    elif shape.startswith("pulse"):
        width = int(shape[5:]) / 100
        amplitudes, phases = np.sin(np.pi * orders * width) / orders, np.full(harmonics, np.pi / 2)
    else:
        raise ValueError(shape)
    spectrum = np.zeros(TABLE_SIZE // 2 + 1, complex)
    spectrum[1 : harmonics + 1] = amplitudes * smoothing * np.exp(1j * (phases - np.pi / 2))
    table = np.fft.irfft(spectrum)
    table /= np.sqrt(np.mean(table**2)) * np.sqrt(2)
    return np.append(table, table[0])


def oscillator(frequency, count: int, shape: str = "saw", phase: float = 0.0) -> np.ndarray:
    """A band-limited wave at a fixed frequency or along a frequency curve."""
    highest = float(np.max(frequency))
    harmonics = min(int(HIGHEST_PARTIAL / highest), TABLE_SIZE // 4)
    harmonics = max(1, int(2 ** (np.floor(np.log2(max(1, harmonics)) * 4) / 4)))
    if np.ndim(frequency) == 0:
        cycles = phase + frequency * time_axis(count)
    else:
        cycles = phase + np.cumsum(frequency) / SAMPLE_RATE
    position = (cycles % 1.0) * TABLE_SIZE
    index = position.astype(np.int32)
    fraction = position - index
    table = wavetable(shape, harmonics)
    return table[index] * (1 - fraction) + table[index + 1] * fraction


def sine(frequency, count: int, phase: float = 0.0) -> np.ndarray:
    if np.ndim(frequency) == 0:
        return np.sin(2 * np.pi * (frequency * time_axis(count) + phase))
    return np.sin(2 * np.pi * (np.cumsum(frequency) / SAMPLE_RATE + phase))


@cache
def butterworth(kind: str, cutoff, order: int) -> np.ndarray:
    return butter(order, cutoff, kind, fs=SAMPLE_RATE, output="sos")


def lowpass(signal: np.ndarray, cutoff: float, order: int = 2) -> np.ndarray:
    return sosfilt(butterworth("lowpass", min(cutoff, 22_000), order), signal, axis=-1)


def highpass(signal: np.ndarray, cutoff: float, order: int = 2) -> np.ndarray:
    return sosfilt(butterworth("highpass", cutoff, order), signal, axis=-1)


def bandpass(signal: np.ndarray, low: float, high: float, order: int = 2) -> np.ndarray:
    return sosfilt(butterworth("bandpass", (low, high), order), signal, axis=-1)


def peaking(signal: np.ndarray, frequency: float, gain_db: float, width: float = 1.0) -> np.ndarray:
    """A bell EQ. `width` is the Q."""
    omega = 2 * np.pi * frequency / SAMPLE_RATE
    amplitude, alpha = 10 ** (gain_db / 40), np.sin(omega) / (2 * width)
    numerator = [1 + alpha * amplitude, -2 * np.cos(omega), 1 - alpha * amplitude]
    denominator = [1 + alpha / amplitude, -2 * np.cos(omega), 1 - alpha / amplitude]
    return lfilter(numerator, denominator, signal, axis=-1)


def swept_lowpass(signal: np.ndarray, cutoff: np.ndarray, resonance: float = 0.8) -> np.ndarray:
    """A 12 dB filter whose cutoff follows a curve. `resonance` is the Q."""
    count = signal.shape[-1]
    omega = 2 * np.pi * np.clip(cutoff[::FILTER_BLOCK], 30, 18_000) / SAMPLE_RATE
    alpha, cosine = np.sin(omega) / (2 * resonance), np.cos(omega)
    scale = 1 / (1 + alpha)
    b0 = (1 - cosine) / 2 * scale
    a1, a2 = -2 * cosine * scale, (1 - alpha) * scale
    out = np.empty_like(signal, dtype=np.float64)
    state = np.zeros((*signal.shape[:-1], 2))
    for block, start in enumerate(range(0, count, FILTER_BLOCK)):
        chunk = signal[..., start : start + FILTER_BLOCK]
        numerator = (b0[block], 2 * b0[block], b0[block])
        out[..., start : start + FILTER_BLOCK], state = lfilter(
            numerator, (1.0, a1[block], a2[block]), chunk, axis=-1, zi=state
        )
    return out


def noise(count: int, rng) -> np.ndarray:
    return rng.standard_normal(count)


def saturate(signal: np.ndarray, drive: float) -> np.ndarray:
    return np.tanh(signal * drive) / np.tanh(drive)


def struck(
    frequencies, amplitudes, fall_times, length: float, rng, release: float = 0.2, shimmer: float = 0.0
) -> np.ndarray:
    """A sum of decaying partials: strings, bars, bells. `shimmer` (Hz) is how fast the paired
    strings of a note beat against each other, differently left and right."""
    held = samples(length)
    count = held + samples(release)
    out = np.zeros((2, count))
    for frequency, amplitude, fall_time in zip(frequencies, amplitudes, fall_times):
        if frequency > HIGHEST_PARTIAL or amplitude < 1e-5:
            continue
        audible = min(count, samples(fall_time * 1.1))
        axis = time_axis(audible)
        phase = rng.random()
        body = amplitude * (0.75 * np.exp(-6.908 * axis / fall_time) + 0.25 * np.exp(-2.3 * axis / fall_time))
        if audible < count:
            body = fade_edges(body, 0.0, 0.3 * fall_time)
        if not shimmer:
            out[:, :audible] += body * np.sin(2 * np.pi * (frequency * axis + phase))
            continue
        for side in (-0.1, 0.1):
            beating = 0.8 + 0.2 * np.cos(
                2 * np.pi * (shimmer * rng.uniform(0.6, 1.4) * axis + rng.uniform(-0.12, 0.12))
            )
            out[int(side > 0), :audible] += (
                body * beating * np.sin(2 * np.pi * (frequency * axis + phase + side))
            )
    out[:, held:] *= decay(count - held, release)
    return out


def plucked(
    frequency: float, length: float, brightness: float, fall_time: float, rng, position: float = 0.18
) -> np.ndarray:
    """A Karplus-Strong string: a noise burst going round a tuned loop that dulls it each time."""
    count = samples(length)
    round_trip = SAMPLE_RATE / frequency
    whole = int(round_trip - 1)
    fraction = round_trip - 1 - whole
    damping = 0.25 * (1 - brightness)
    taps = np.convolve([1 - fraction, fraction], [damping, 1 - 2 * damping, damping])
    taps *= 10 ** (-3 / (frequency * fall_time))

    burst = lowpass(noise(whole + 4, rng), 900 + 7_000 * brightness, 1)
    burst -= burst.mean()
    burst /= np.sqrt(np.mean(burst**2)) + 1e-9
    excitation = np.zeros(count + 2 * whole + 8)
    excitation[: whole + 4] = fade_edges(burst, 0.0004, 0.0004)
    comb = max(1, int(whole * position))
    excitation[comb : comb + whole + 4] -= 0.7 * burst

    lead_in = whole + 4
    string = np.zeros(lead_in + len(excitation))
    step = whole
    for start in range(lead_in, lead_in + count, step):
        stop = min(start + step, len(string))
        size = stop - start
        block = excitation[start - lead_in : start - lead_in + size].copy()
        for tap, gain in enumerate(taps):
            source = start - whole - tap
            block += gain * string[source : source + size]
        string[start:stop] = block
    return string[lead_in : lead_in + count]


def smooth(curve: np.ndarray, seconds: float) -> np.ndarray:
    """Rounds the corners of a control curve without delaying it."""
    size = samples(seconds) | 1
    window = np.hanning(size + 2)[1:-1]
    padded = np.pad(curve, size // 2, mode="edge")
    return fftconvolve(padded, window / window.sum(), mode="valid")
