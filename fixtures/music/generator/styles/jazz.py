"""Jazz for small rooms: walking bass, brushes and a tune that is stated, taken apart and restated."""

import numpy as np

from instruments import clarinet, flugelhorn, flute, guitar, nylon_guitar, piano, upright_bass, vibraphone
from notation import Phrase, bass, chart, comp, melody, pads, walking
from song import Song

# The ride pattern in swung eighths: ding, ding-a-ding.
RIDE = {"ride": "x.xo x.xo", "hat": "..x...x."}


def small_room(name: str, bpm: float, in_key: str, **settings) -> Song:
    settings = {"room": "studio", "balance": "natural", "glue": 0.6} | settings
    return Song(name, bpm, in_key, **settings)


def walk(song: Song, harmony, seed: int) -> Phrase:
    return walking(harmony, np.random.default_rng(seed))


def quillfeather_blues() -> Song:
    song = small_room("Quillfeather Blues", 132, "F major", swing=0.15)
    form = chart("F7 | Bb7 | F7 | Cm7 F7 | Bb7 | Bdim7 | F7 | Am7b5 D7b9 | Gm7 | C7 | F7 D7b9 | Gm7 C7")
    head = (
        "5e 6e 1'e b3'e 3'q 1'q | 4'e 3'e 1'e 6e 4q rq | 5e 6e 1'e b3'e 3'q 1'q | b7e 1'e re 5e b7q rq | "
        "5e 6e 1'e b3'e 4'q 1'q | b3'e 1'e 6e #4e 6q rq | 5e 6e 1'e 3'e 5'q 3'q | b7'e 5'e 3'e 1'e #1'q 3'q | "
        "4'q 2'e 1'e 6q 4q | 5e 7e 2'e 4'e 3'e 2'e 1'e 7e | 1'q. 5e 6q #1'q | 2'q 1'e 6e 5q rq"
    )
    solo = (
        "3'e 5'e b7'e 5'e 3'e 1'e 6e 5e | 4e 6e 1'e b3'e 2'e 1'e b7e 1'e | 6q 5e 3e re 1e 3e 5e | b7e 2'e 1'e b7e 6e 5e 4e 3e | "
        "6e 4e 6e 1'e b3'q. 2'e | 1'e #4e 6e 1'e b3'e 1'e 6e 1'e | 1'e 2'e b3'e 3'e 5'q rq | b7'e 5'e 3'e 2'e #1'e 3'e b7e 5e | "
        "4e 6e 1'e 2'e 4'q. 2'e | 2'e 1'e 7e b6e 5e 4e 3e 2e | 1q 3e 5e 6q #1'e 3'e | 2'e 1'e 6e 4e 5q rq"
    )
    riffs = (
        "1'e re b3'e 1'e rq 1'e b3'e | 1'e re b3'e 1'e rh | 1'e re b3'e 3'e 5'q 3'e 1'e | b7e 1'e b7e 5e 3q rq | "
        "4'e re b3'e 4'e rq b3'e 1'e | b3'e 1'e 6e #4e rh | 5'q 3'e 1'e 6q 5e 3e | 5e b7e 2'e 5'e b7'e 5'e 3'e #1'e | "
        "2'q. 4'e 6'q 4'q | 5'e 4'e 2'e 7e 5q rq | 1'e 3'e 5'q 6'e 5'e 3'e #1'e | 2'q 4'q 7q rq"
    )
    right = song.lead("right hand", piano, -18, room=0.2)
    for chorus, line in enumerate((head, solo, riffs, head)):
        right.play(melody(line, song.key, 4), chorus * 12)
    left = song.add_part("left hand", piano, -25, room=0.2)
    left.play(comp(form, "..x..... ..x..x..", 50, 65, 3, steps_per_beat=2), 0, 4)
    low = song.add_part("bass", upright_bass, -19, room=0.05)
    low.play(bass(form, "1h 5h", 33), 0)
    for chorus in (1, 2, 3):
        low.play(walk(song, form, chorus), chorus * 12)

    drums = song.drums("jazz", 0, room=0.15)
    drums.play({"snare": "..x...x.", "hat": "..x...x."}, 0, 12, steps_per_beat=2)
    drums.play(RIDE, 12, 36, steps_per_beat=2)
    drums.play({"kick": "o.o.o.o."}, 12, 36, steps_per_beat=2, volume=0.6)
    drums.play({"stick": "...o.... .....o.. ........ .o...x.."}, 12, 36, steps_per_beat=2, volume=0.7)
    drums.hit("crash", 24, 0.5)
    drums.hit("crash", 36, 0.5)
    end = chart("F69 | %")
    left.play(pads(end, 50, 65, 4), 48)
    low.play(bass(end, "1q 5q 1'h", 29), 48)
    right.play(melody("rq 5e 6e 1'h | rw", song.key, 5), 48)
    drums.hit("ride", 48, 0.8)
    song.slow_down(47, 48, 0.85)
    song.shape((0, -2), (12, -1), (24, 1), (36, 2))
    return song


def low_tide_ballad() -> Song:
    song = small_room("Low Tide (ballad)", 66, "Db major", swing=0.12, room="hall", room_level=0.8)
    verse = chart("Dbmaj9 | Bbm9 | Ebm9 | Ab13 | Fm7 | Bb7b9 | Ebm9 | Ab13sus4 Ab7b9")
    middle = chart("Gbmaj9 | Gbm6 | Fm7 | Bbm7 | Ebm9 | Ab13 | Fm7 Bb7b9 | Ebm9 Ab13")
    end = chart("Dbmaj9 | %")

    left = song.add_part("piano", piano, -21, room=0.25)
    left.play(comp(verse, "x---.... ..x-....", 50, 70, steps_per_beat=2, spread=0.02), 0)
    left.play(pads(middle, 50, 70), 8).play(
        comp(verse, "x---.... ..x-....", 50, 70, steps_per_beat=2, spread=0.02), 16
    )
    left.play(pads(end, 50, 70, 5), 24)
    low = song.add_part("bass", upright_bass, -19, room=0.05)
    low.play(bass(verse, "1h. 5q", 33), 0).play(bass(middle, "1h 5q aq", 33), 8).play(
        bass(verse, "1h 5q aq", 33), 16
    )
    low.play(bass(end, "1w", 33), 24)

    first = "re 5e 1'e 3'e 5'q. 3'e | 1'h. 7e 6e | 6q. 4e 2'q 1'q | 7h 5q 3q | 3q 5q 7q. 2'e | #1'h 3'q 5'q | 4'q. 3'e 2'q 6q | 2'h 7h"
    second = "1'q 3'q 5'h | b6'h 5'q 2'q | 5'q. 3'e 7h | 1'q 3'q 6h | 4'q. 3'e 2'q 1'q | 7h 2'q 4'q | 3'q 1'q #1'q 3'q | 2'h 7h"
    horn = song.lead("flugelhorn", flugelhorn, -18, room=0.35)
    horn.play(melody(first, song.key, 4), 0)
    fills = song.lead("piano melody", piano, -19, room=0.3)
    fills.play(melody(second, song.key, 4), 8)
    horn.play(melody(first, song.key, 4), 16).play(melody("5'h 3'h | 1'w", song.key, 4), 24)

    drums = song.drums("jazz", -1, room=0.25)
    drums.play({"sweep": "x.x.x.x.", "hat": "..x...x."}, 0, 24, steps_per_beat=2)
    drums.play({"snare": ".....o.. ...o...."}, 8, 16, steps_per_beat=2)
    drums.play({"ride": "x.xo x.xo"}, 8, 8, steps_per_beat=2, volume=0.6)
    song.slow_down(22, 25, 0.7)
    song.shape((0, -2), (8, 0), (14, 2), (16, -1), (22, 1), (25, -3))
    return song


def three_cups_before_nine() -> Song:
    song = small_room("Three Cups Before Nine", 160, "G major", beats_per_bar=3, swing=0.12)
    form = chart(
        "Gmaj7 | Em7 | Am9 | D13 | Bm7 | E7b9 | Am9 | D13 | Dm7 | G13 | Cmaj7 | F13 | Bm7 | E7b9 | Am7 | D7b9",
        3,
    )
    tune = (
        "5q 1'q 3'q | 2'h 7q | 1'q. 7e 6q | 3h. | 5q 7q 2'q | #1'q. 2'e 3'q | 4'h 3'q | 6q. 7e 2'q | "
        "4'q 2'q 5q | b7h 6q | 3'q 1'q 6q | b6h 5q | 5q 7q 2'q | #1'h 3'q | 4'q. 3'e 1'q | 7h."
    )
    solo = (
        "7e 1'e 3'e 5'e 7'e 5'e | 3'q 1'q 5q | 2'e 4'e 6'e 5'e 4'e 2'e | 3'q. 2'e 7q | 5'e 4'e 2'e 7e 5e 3e | #1'e 3'e 5'e 4'e 3'e #1'e | "
        "4'q 6'q 4'q | 3'e 2'e 7e 6e 5q | 4e 6e 1'e 2'e 4'q | 3'e 2'e b7e 6e 5q | 4e 6e 1'e 3'e 5'q | 5'e 4'e 2'e b7e b6q | "
        "2'q. 7e 5q | 3e 5e #1'e 3'e 5'e 3'e | 4'e 2'e 1'e 6e 4q | b6e 7e 2'e 4'e b6'q"
    )
    vibes = song.lead("vibes", vibraphone, -18, room=0.25)
    vibes.play(melody(tune, song.key, 4, 3), 8).play(melody(solo, song.key, 4, 3), 24)
    keys = song.lead("piano melody", piano, -19, room=0.2, pan=-0.15)
    keys.play(melody(solo, song.key, 4, 3), 40)
    vibes.play(melody(tune, song.key, 4, 3), 56)
    hands = song.add_part("piano", piano, -24, room=0.2, pan=-0.15)
    vamp = chart("Gmaj7 | Am9 | Gmaj7 | D13", 3)
    pulse = "x-..x-"
    hands.play(comp(vamp, pulse, 52, 70, steps_per_beat=2), 0, 2)
    hands.play(comp(form, pulse, 52, 70, steps_per_beat=2), 8, 2).play(
        comp(form, "..x...", 50, 66, 3, steps_per_beat=2), 40
    )
    hands.play(comp(form, pulse, 52, 70, steps_per_beat=2), 56)
    low = song.add_part("bass", upright_bass, -19, room=0.05)
    low.play(bass(vamp, "1h.", 31, 3), 0, 2).play(bass(form, "1h 5q", 31, 3), 8)
    for chorus in (1, 2):
        low.play(walk(song, form, 10 + chorus), 8 + 16 * chorus)
    low.play(bass(form, "1h 5q", 31, 3), 56)

    drums = song.drums("jazz", 0, room=0.15)
    drums.play({"ride": "x.xox.", "hat": "..x..."}, 4, 68, steps_per_beat=2)
    drums.play({"snare": "...o.. .....o"}, 8, 16, steps_per_beat=2)
    drums.play({"stick": "...... ...o.. .....o ..o..."}, 24, 32, steps_per_beat=2, volume=0.7)
    end = chart("Gmaj9 | Am9 | Gmaj9 | %", 3)
    hands.play(pads(end, 52, 70), 72)
    low.play(bass(end, "1h.", 31, 3), 72)
    vibes.play(melody("5q 1'q 3'q | 2'h 7q | 7h. | rh.", song.key, 4, 3), 72)
    song.slow_down(72, 75, 0.7)
    return song


def bossa_da_varanda() -> Song:
    song = small_room("Bossa da Varanda", 134, "D minor")
    form = chart(
        "Dm9 | % | Em7b5 | A7b9 | Dm9 | % | Am7b5 | D7b9 | Gm9 | C13 | Fmaj9 | Bbmaj7 | Em7b5 | A7b9 | Dm9 | A7b9"
    )
    tune = (
        "5q. 4e 3e 5e rq | 2'e 1'e 7e 5e rh | 4q. 3e 2e 6e rq | #7h 2'h | 1'q. 7e 5e 3e rq | 4e 5e re 7e 5h | "
        "7q. 5e b2'e 1'e rq | #3'h 5'q 1'q | 3'q. 2'e 1'e 6e rq | 2'q. 1'e 7e 4e rq | 5q. 7e 2'e 3'e rq | 1'h. 6q | "
        "4'q. 3'e 2'e 6e rq | #7q. 2'e 4'h | 3'e 2'e 1'e 5e 1'h | rw"
    )
    hands = song.add_part("guitar", nylon_guitar, -21, room=0.15, pan=-0.2)
    clave = "x-.x-.x- ..x-.x-."
    hands.play(comp(form, clave, 50, 69), 0, 3)
    low = song.add_part("bass", upright_bass, -19, room=0.05)
    low.play(bass(form, "1q. 5e 5q. 1e", 33), 0, 3)
    air = song.lead("flute", flute, -18.5, room=0.3, echo=0.1)
    air.play(melody(tune, song.key, 5), 16)
    song.lead("guitar melody", guitar, -19, room=0.25, pan=0.15).play(melody(tune, song.key, 4), 0)
    air.play(melody(tune, song.key, 5), 32)

    drums = song.drums("jazz", 0, room=0.12)
    drums.play({"shaker": "xoxoxoxo xoxoxoxo"}, 0, 48, volume=0.9)
    drums.play({"rim": "x..x..x. ..x..x.."}, 8, 40)
    drums.play({"kick": "x.....xx ......xx"}, 16, 32, volume=0.6)
    end = chart("Dm9 | %")
    hands.play(pads(end, 50, 69), 48)
    low.play(bass(end, "1w", 26), 48)
    air.play(melody("3'e 2'e 1'e 5e 2'h | rw", song.key, 5), 48)
    song.slow_down(47, 48.5, 0.8)
    return song


def last_tram_tag() -> Song:
    """Half a minute of hurry with a full stop at the end."""
    song = small_room("Last Tram Tag", 204, "Bb major", swing=0.09)
    form = chart("Bb6 G7b9 | Cm7 F7 | Dm7 G7b9 | Cm7 F7 | Bb7 | Eb6 Ebm6 | Dm7 G7b9 | Cm7 F7")
    line = (
        "1'e 3'e 5'e 3'e #1'e 3'e 5'e b7'e | 6'e 4'e 2'e 1'e 7e 2'e 4'e 6'e | 5'e 3'e 7e 5e #1'e 3'e 5e b7e | 6e 2'e 1'e 6e 7q 5q | "
        "1'e 3'e 5'e b7'e 1''q 5'q | 6'e 4'e 1'e 6e b6e 1'e 4'e 2'e | 3'e 5'e 3'e 7e #1'e 3'e 5e b7e | 6q 2'e 4'e 5'q rq"
    )
    other = (
        "5'q rq 3'e 5'e #1''q | 6'q 4'e 2'e 7q rq | 3'e 4'e 5'e 7'e 6'e 5'e 3'e #1'e | 2'e 4'e 6'e 4'e 2'q 7q | "
        "3'e 2'e 1'e b7e 3e 5e b7e 1'e | 4'q 6'e 4'e b6'q 4'q | 5'e 3'e 2'e 7e 6e #1'e 3'e 5'e | 4'e 2'e 1'e 6e 7q rq"
    )
    reed = song.lead("clarinet", clarinet, -19, room=0.2, pan=0.15)
    keys = song.lead("piano", piano, -18.5, room=0.15, pan=-0.1)
    reed.play(melody(line, song.key, 4), 0)
    keys.play(melody(line, song.key, 4), 0, volume=0.8).play(melody(other, song.key, 4), 8)
    reed.play(melody(line, song.key, 4), 16)
    song.add_part("left hand", piano, -25, room=0.15, pan=-0.1).play(
        comp(form, "..x..x.. .x....x.", 50, 65, 3, steps_per_beat=2), 0, 3
    )
    low = song.add_part("bass", upright_bass, -19, room=0.05)
    for chorus in range(3):
        low.play(walk(song, form, 20 + chorus), chorus * 8)
    drums = song.drums("jazz", 0, room=0.12)
    drums.play(RIDE, 0, 24, steps_per_beat=2)
    drums.play({"stick": ".....x.. ...x.... ..o..... .....x.x"}, 0, 24, steps_per_beat=2, volume=0.7)
    stop = chart("Bb69")
    song.parts[2].play(pads(stop, 55, 74, 5).staccato(0.12), 24).play(
        pads(stop, 55, 74, 5).staccato(0.1), 24.5
    )
    low.play(bass(stop, "1e rq. 1e rq.", 34), 24)
    reed.play(melody("1'e rq. 1'e rq.", song.key, 5), 24)
    drums.play({"stick": "x.......x.......", "kick": "x.......x......."}, 24)
    return song
