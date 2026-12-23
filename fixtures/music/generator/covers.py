"""Album covers: one geometric motif in a small palette, drawn with numpy."""

import zlib

import numpy as np

SIZE = 500
OVERSAMPLING = 2

PALETTES = {
    "dusk": ("#2b2440", "#6b3f5e", "#c4664f", "#e9a45f", "#f3dcae"),
    "night": ("#0d1330", "#1d2a5e", "#3f5fae", "#f2c14e", "#f7ecd0"),
    "citrus": ("#23395b", "#e4572e", "#f3a712", "#a8c686", "#fbf3df"),
    "sea": ("#0b2f3a", "#125766", "#2f8f8b", "#9fd1b8", "#f1ead2"),
    "frost": ("#20304a", "#4d6a8c", "#8fb3c9", "#cfe2e6", "#f6f4ee"),
    "neon": ("#160b33", "#4a1a72", "#c2347f", "#ff8552", "#ffd166"),
    "ochre": ("#2d1f1a", "#7c3f24", "#c9822b", "#e6bf6a", "#f4e8cf"),
    "garden": ("#1f3527", "#3f6b45", "#86a65a", "#e0b84c", "#f5edd6"),
}


def palette(name: str) -> np.ndarray:
    return np.array([[int(colour[i : i + 2], 16) for i in (1, 3, 5)] for colour in PALETTES[name]], float)


def cover(album_name: str, description: str) -> np.ndarray:
    """A square RGB picture, always the same for the same album."""
    motif, colours = description.split()
    rng = np.random.default_rng(zlib.crc32(album_name.encode()))
    side = SIZE * OVERSAMPLING
    y, x = np.mgrid[0:side, 0:side] / side
    index = MOTIFS[motif](x, y, rng)
    picture = palette(colours)[index]
    picture = picture.reshape(SIZE, OVERSAMPLING, SIZE, OVERSAMPLING, 3).mean(axis=(1, 3))
    return np.clip(picture, 0, 255).astype(np.uint8)


def hills(x, y, rng):
    index = np.full(x.shape, 4)
    centre = rng.uniform(0.3, 0.7), rng.uniform(0.2, 0.32)
    index[(x - centre[0]) ** 2 + (y - centre[1]) ** 2 < 0.011] = 3
    for layer, colour in enumerate((3, 2, 1, 0)):
        ridge = 0.42 + 0.14 * layer
        for wave in range(1, 4):
            ridge = ridge + 0.05 / wave * np.sin(
                2 * np.pi * (x * wave * rng.uniform(0.5, 1.2) + rng.random())
            )
        index[y > ridge] = colour
    return index


def waves(x, y, rng):
    index = np.full(x.shape, 4)
    for line in range(11):
        height = 0.24 + line * 0.075
        crest = height + 0.018 * np.sin(2 * np.pi * (x * (1.6 + 0.12 * line) + rng.random())) * (
            1 + line * 0.12
        )
        index[y > crest] = (3, 2, 1, 0, 1, 2, 1, 0, 1, 0, 0)[line]
        index[(y > crest) & (y < crest + 0.006)] = 4
    return index


def sun(x, y, rng):
    index = np.where(y < 0.32, 0, np.where(y < 0.66, 1, 0))
    disc = (x - 0.5) ** 2 + (y - 0.45) ** 2 < 0.078
    gaps = (y > 0.42) & (((y - 0.42) * 17) % 1 < (y - 0.42) * 1.9)
    index[disc & ~gaps] = np.where(y < 0.42, 4, 3)[disc & ~gaps]
    floor = y > 0.66
    depth = np.maximum(y - 0.66, 1e-4)
    lines = (np.abs(((x - 0.5) / depth * 0.35) % 1 - 0.5) > 0.47) | (np.abs((0.05 / depth) % 1 - 0.5) > 0.46)
    index[floor & lines] = 2
    return index


def arcs(x, y, rng):
    tiles = 4
    column, row = (x * tiles).astype(int), (y * tiles).astype(int)
    corner = rng.integers(0, 4, (tiles, tiles))[row, column]
    base = rng.integers(0, 5, (tiles, tiles))
    ring = (base + rng.integers(1, 5, (tiles, tiles))) % 5
    inside_x, inside_y = x * tiles % 1, y * tiles % 1
    inside_x = np.where(corner % 2 == 0, inside_x, 1 - inside_x)
    inside_y = np.where(corner < 2, inside_y, 1 - inside_y)
    distance = np.hypot(inside_x, inside_y)
    index = base[row, column]
    index = np.where(distance < 0.95, ring[row, column], index)
    index = np.where(distance < 0.58, base[row, column], index)
    return np.where(distance < 0.26, (ring[row, column] + 1) % 5, index)


def dots(x, y, rng):
    grid = 15
    column, row = (x * grid).astype(int), (y * grid).astype(int)
    centre = rng.uniform(0.35, 0.65, 2)
    distance = np.hypot((column + 0.5) / grid - centre[0], (row + 0.5) / grid - centre[1])
    radius = np.clip(0.48 - 0.62 * distance, 0.04, 0.46)
    inside = np.hypot(x * grid % 1 - 0.5, y * grid % 1 - 0.5) < radius
    return np.where(inside, np.where(distance < 0.2, 3, np.where(distance < 0.4, 2, 4)), 0)


def blocks(x, y, rng):
    index = np.full(x.shape, 4)
    edges_x = np.sort(rng.choice(np.arange(1, 8), 3, replace=False)) / 8
    edges_y = np.sort(rng.choice(np.arange(1, 8), 3, replace=False)) / 8
    column, row = np.searchsorted(edges_x, x), np.searchsorted(edges_y, y)
    index = rng.permutation([0, 1, 2, 3, 4, 4, 1, 2, 3, 4, 0, 4, 2, 4, 3, 1])[row * 4 + column]
    for edge in edges_x:
        index = np.where(np.abs(x - edge) < 0.008, 0, index)
    for edge in edges_y:
        index = np.where(np.abs(y - edge) < 0.008, 0, index)
    return index


def pixels(x, y, rng):
    """A mirrored creature on a small grid."""
    grid = 16
    half = rng.random((10, 5)) < 0.56
    half[3, 2] = half[3, 3] = False
    body = np.hstack([half, half[:, ::-1]])
    canvas = np.where(np.indices((grid, grid)).sum(axis=0) % 2, 0, 1)
    canvas[3:13, 3:13] = np.where(body, np.where(np.arange(10)[:, None] < 5, 3, 2), canvas[3:13, 3:13])
    return canvas[(y * grid).astype(int), (x * grid).astype(int)]


MOTIFS = {
    "hills": hills,
    "waves": waves,
    "sun": sun,
    "arcs": arcs,
    "dots": dots,
    "blocks": blocks,
    "pixels": pixels,
}
