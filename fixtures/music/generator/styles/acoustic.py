"""Songs for a wooden room: picked guitars, a piano, one voice on top."""

from instruments import (
    accordion,
    clarinet,
    felt_piano,
    guitar,
    nylon_guitar,
    piano,
    solo_cello,
    solo_violin,
    strings,
    upright_bass,
    whistle,
)
from notation import Phrase, arpeggio, bass, chart, comp, fingerpick, melody, pads, strum
from song import Song


def wooden(name: str, bpm: float, in_key: str, **settings) -> Song:
    settings = {"room": "studio", "balance": "natural", "glue": 0.6} | settings
    return Song(name, bpm, in_key, **settings)


def letters_from_the_allotment() -> Song:
    song = wooden("Letters from the Allotment", 92, "C major")
    verse = chart("C | G/B | Am7 | Fmaj7 | C | G | F | G7sus4 G")
    lift = chart("Am7 | Em7 | Fmaj7 | C | Dm7 | F | G7sus4 | G")
    picking = "0 3 2 4 1 3 2 4"

    hands = song.add_part("guitar", guitar, -19, room=0.2, pan=-0.25)
    for bar, harmony in ((0, verse), (8, verse), (16, lift), (24, verse)):
        hands.play(fingerpick(harmony, picking, 0.5), bar)
    second = song.add_part("second guitar", nylon_guitar, -23, room=0.25, pan=0.4)
    second.play(strum(lift, "D--uD-du", strings=5, lowest=43), 16).play(
        arpeggio(verse, "2 . 3 . 4 . 3 .", 0.5, 60, 79, ring=2), 24
    )
    low = song.add_part("bass", upright_bass, -21, room=0.05)
    low.play(bass(verse, "1h 5h", 28), 8).play(bass(lift, "1q. 1e 5h", 28), 16).play(
        bass(verse, "1h 5h", 28), 24
    )

    first = "3'h 5'q 3'q | 2'h. 1'e 2'e | 3'q. 2'e 1'q 5q | 6h 1'h | 5q 1'q 3'q 5'q | 5'q. 4'e 2'h | 1'q 4'q 3'q 1'q | 2'h. rq"
    middle = "5'q. 3'e 1'q 3'q | 2'h 7h | 1'q. 6e 1'q 4'q | 3'w | 4'q. 3'e 2'q 6q | 1'q 2'q 4'h | 5'h 4'h | 2'h. rq"
    tune = song.lead("whistle", whistle, -18, room=0.35, echo=0.08)
    tune.play(melody(first, song.key, 4), 8).play(melody(middle, song.key, 4), 16).play(
        melody(first, song.key, 4), 24
    )
    low_strings = song.add_part("strings", strings, -25, room=0.4)
    low_strings.play(pads(lift, 55, 74, 3), 16).play(pads(verse, 55, 74, 3), 24).volume(
        (16, -10), (20, 0), (32, 0)
    )

    drums = song.drums("jazz", -2, room=0.15)
    drums.play({"shaker": "xoxoxoxo xoxoxoxo"}, 16, 16)
    drums.play({"kick": "x....... x......."}, 16, 16)
    end = chart("Fmaj7 | C | %")
    hands.play(fingerpick(end, picking, 0.5), 32)
    low.play(bass(end, "1w", 28), 32)
    tune.play(melody("1'q 4'q 3'q 2'q | 1'w | rw", song.key, 4), 32)
    song.slow_down(32, 34, 0.65)
    return song


def slow_train_home() -> Song:
    song = wooden("Slow Train Home", 74, "G major", room="hall", room_level=0.7)
    verse = chart("G | D/F# | Em7 | Cmaj7 | G/B | Am7 | D7sus4 | D7")
    refrain = chart("Cadd9 | D | Bm7 | Em7 | Am7 | Cm6 | G/D | D7")
    end = chart("Cadd9 | Cm6 | Gadd9 | %")

    left = song.add_part("piano", piano, -21, room=0.25)
    rolling = "0 1 2 3 4 3 2 1"
    for bar, harmony in ((0, verse), (8, verse), (16, refrain), (24, verse), (32, refrain)):
        left.play(arpeggio(harmony, rolling, 0.5, 48, 67, ring=2.5), bar)
        left.play(bass(harmony, "1w", 36, velocity=0.6), bar)
    left.play(pads(end, 48, 67), 40).play(bass(end, "1w", 36), 40)

    first = "3'q. 2'e 1'q 5q | 2'h. 7q | 1'q. 7e 5q 3q | 5h. rq | 2'q. 3'e 5'q 2'q | 3'h 1'h | 2'q 1'q 6q 1'q | 7h. rq"
    second = "3'q. 2'e 1'q 5q | 2'h. 5'q | 5'q. 3'e 2'q 7q | 1'h. rq | 7q. 1'e 2'q 5'q | 5'q 3'h 1'q | 2'h 1'h | 7h. rq"
    chorus = "5'h. 3'q | 4'q. 3'e 2'h | 2'q. 7e 5'q 2'q | 3'h. rq | 1'q 3'q 5'q 6'q | b6'h 5'h | 5'h 7q 2'q | 2'q. 7e 6h"
    right = song.lead("right hand", piano, -18, room=0.28)
    cello = song.lead("cello", solo_cello, -18.5, room=0.35)
    right.play(melody(first, song.key, 4), 8)
    right.play(melody(chorus, song.key, 4), 16)
    cello.play(melody(second, song.key, 3), 24)
    right.play(melody(chorus, song.key, 4), 32)
    cello.play(melody(chorus, song.key, 3), 32, volume=0.8).volume((24, 0), (31.5, 0), (32.5, -4), (40, -4))
    right.play(melody("5'q 3'q 2'q 1'q | b6h 1'h | 2'w | rw", song.key, 4), 40)
    haze = song.add_part("strings", strings, -24, room=0.4)
    haze.play(pads(refrain, 57, 76, 3), 16).play(pads(verse, 57, 76, 3), 24).play(
        pads(refrain, 57, 76, 3), 32
    )
    haze.play(pads(end, 57, 76, 3), 40).volume((16, -10), (22, 0), (40, 0), (44, -6))
    low = song.add_part("bass", upright_bass, -21, room=0.05)
    for bar, harmony in ((16, refrain), (24, verse), (32, refrain)):
        low.play(bass(harmony, "1h. 5q", 28), bar)
    song.slow_down(39, 42, 0.68)
    song.shape((0, -1), (16, 0), (24, -1), (32, 2), (39, 2), (44, -3))
    return song


def pebble_road() -> Song:
    """A jig-ish thing in six-eight. One beat here is an eighth note."""
    song = wooden("Pebble Road", 196, "D major", beats_per_bar=6)
    first_half = chart("D | A/C# | Bm | G | D/F# | G | A7sus4 | A", 6)
    second_half = chart("Bm | G | D | A | Bm | G | Asus4 | A", 6)

    hands = song.add_part("guitar", guitar, -20, room=0.15, pan=-0.3)
    pattern = "D-dD-u"
    order = [
        (4, first_half),
        (12, first_half),
        (20, second_half),
        (28, first_half),
        (36, second_half),
        (44, first_half),
    ]
    hands.play(fingerpick(chart("D | A/C# | Bm | G", 6), "0 2 3 4 3 2", 1.0), 0)
    for bar, harmony in order:
        hands.play(strum(harmony, pattern, steps_per_beat=1, lowest=38), bar)
    low = song.add_part("bass", upright_bass, -20, room=0.05)
    for bar, harmony in order[1:]:
        low.play(bass(harmony, "1h. 5h.", 28, 6), bar)

    tune_a = "5h 1'q 1'q 2'q 3'q | 2'h 7q 5h. | 6h 1'q 3'h 2'q | 1'h. 6h 5q | 3'h 5'q 5'q 3'q 1'q | 6'h 5'q 3'h 1'q | 2'h. 4'h 3'q | 2'wh"
    tune_b = "6'h 5'q 3'h 5'q | 6'h. 4'h. | 5'h 3'q 1'q 2'q 3'q | 2'h. 5h. | 3'h 2'q 1'h 7q | 6h 1'q 4'h 3'q | 2'h. 1'h. | 7h. 2'h."
    fiddle = song.lead("fiddle", solo_violin, -18, room=0.25)
    fiddle.play(melody(tune_a, song.key, 4, 6), 12).play(melody(tune_b, song.key, 4, 6), 20)
    pipes = song.lead("whistle", whistle, -19, room=0.3)
    pipes.play(melody(tune_a, song.key, 4, 6), 28).play(melody(tune_a, song.key, 4, 6), 44, volume=0.8)
    fiddle.play(melody(tune_b, song.key, 4, 6), 36).play(melody(tune_a, song.key, 4, 6), 44)
    box = song.add_part("accordion", accordion, -24, room=0.2, pan=0.3)
    box.play(pads(second_half, 57, 74, 3), 20).play(pads(second_half, 57, 74, 3), 36).play(
        pads(first_half, 57, 74, 3), 44
    )

    drums = song.drums("studio", -2, room=0.15)
    drums.play({"kick": "x..x..", "tambourine": "..x..x"}, 20, 32, steps_per_beat=1)
    drums.play({"low_conga": "x.ox.o"}, 28, 24, steps_per_beat=1)
    end = chart("G | D | %", 6)
    hands.play(strum(end, "D-----", steps_per_beat=1, lowest=38), 52)
    low.play(bass(end, "1wh", 28, 6), 52)
    fiddle.play(melody("4'h 3'q 2'h 6q | 1'wh | rwh", song.key, 4, 6), 52)
    song.slow_down(51, 54, 0.7)
    song.shape((0, 6), (3.9, 6), (4, 2), (11.9, 2), (12, 0), (44, 1))
    return song


def kitchen_floor_waltz() -> Song:
    song = wooden("Kitchen Floor Waltz", 126, "A major", beats_per_bar=3)
    verse = chart("A | E/G# | F#m7 | D | A/C# | Bm7 | E7sus4 | E7", 3)
    turn = chart("F#m | C#m7 | D | A | Bm7 | F#m/A | B7 | E7", 3)

    box = song.add_part("accordion", accordion, -21, room=0.2, pan=0.25)
    low = song.add_part("bass", upright_bass, -19, room=0.05)
    order = [(0, verse), (8, verse), (16, turn), (24, verse), (32, turn), (40, verse)]
    for bar, harmony in order:
        low.play(bass(harmony, "1q rh", 31, 3), bar)
        box.play(waltz_chords(harmony), bar)
    first = "5q. 6e 1'q | 7h 2'q | 1'q. 7e 6q | 4h 6q | 3'q. 2'e 1'q | 2'q 1'q 6q | 1'h 6q | 7h."
    second = (
        "5q. 6e 1'q | 7q 2'q 5'q | 3'q. 2'e 1'q | 6'h 4'q | 5'q. 4'e 3'q | 4'q 2'q 6q | 4'q 3'q 1'q | 2'h 7q"
    )
    middle = "3'h 1'q | 5'h 3'q | 4'q. 3'e 2'q | 1'h. | 4'q 2'q 6q | 3'q 1'q 6q | 2'q. #4e 6q | 2'q 7q 5q"
    reed = song.lead("clarinet", clarinet, -18, room=0.25)
    fiddle = song.lead("fiddle", solo_violin, -18.5, room=0.28)
    reed.play(melody(first, song.key, 4, 3), 8).play(melody(middle, song.key, 4, 3), 16)
    fiddle.play(melody(second, song.key, 4, 3), 24).play(melody(middle, song.key, 4, 3), 32)
    reed.play(melody(second, song.key, 4, 3), 40)
    fiddle.play(melody(first, song.key, 5, 3), 40, volume=0.7)
    strings_part = song.add_part("guitar", nylon_guitar, -24, room=0.2, pan=-0.35)
    for bar, harmony in order[2:]:
        strings_part.play(fingerpick(harmony, "0 2 3 4 3 2", 0.5, lowest=45), bar)
    end = chart("D | E7 | A | %", 3)
    box.play(pads(end, 57, 73, 3), 48)
    low.play(bass(end, "1h.", 31, 3), 48)
    reed.play(melody("6q 1'q 4'q | 3'q 2'q 7q | 1'h. | rh.", song.key, 4, 3), 48)
    song.slow_down(47, 50, 0.7)
    return song


def waltz_chords(harmony) -> Phrase:
    """Chords on beats two and three."""
    return comp(harmony, ".xx", 57, 73, 3, steps_per_beat=1).staccato(0.55)


def winter_coat() -> Song:
    """Piano alone, quiet, and never quite in time."""
    song = wooden("Winter Coat", 68, "E minor", room="hall", loudness=-20, glue=0.0)
    verse = chart("Em | Cmaj7 | G/B | D/F# | Em/G | Am9 | Cmaj7 | B7sus4 B7")
    middle = chart("Gadd9 | D/F# | Am7 | Em | Cmaj7 | G/B | F#m7b5 | B7")
    end = chart("Em | Am9 | Em9 | %")

    left = song.add_part("left hand", felt_piano, -21, room=0.3)
    right = song.lead("right hand", felt_piano, -18, room=0.32)
    for bar, harmony, order in (
        (0, verse, "0 2 3 2 4 3 2 3"),
        (8, middle, "0 1 2 3 4 3 2 1"),
        (16, verse, "0 2 3 2 4 3 2 3"),
    ):
        left.play(arpeggio(harmony, order, 0.5, 45, 64, ring=2.5, velocity=0.5), bar)
        left.play(bass(harmony, "1w", 33, velocity=0.55), bar)
    left.play(pads(end, 45, 64, velocity=0.5), 24).play(bass(end, "1w", 28, velocity=0.5), 24)
    first = "rq 5q 1'q 2'q | 3'h. 2'q | 2'q. 7e 5h | 4q. 3e 2h | rq 5q 1'q 3'q | 5'h 3'q 1'q | 3'q. 2'e 7q 5q | 1'h #7h"
    again = "rq 5q 1'q 2'q | 3'h 5'q 6'q | 5'h 2'q 7q | 7q. 1'e 2'h | 3'q. 2'e 1'q 7q | 5'h 4'q 1'q | 3'h 2'q 7q | 1'h #7h"
    centre = "5'q. 6'e 7'q 5'q | 4'h 2'h | 1'q. 3'e 5'h | 3'q 2'q 1'h | 3'q. 5'e 7'q 5'q | 5'h 2'h | 4'q 1'q 6h | 4'q 2'q #7h"
    right.play(melody(first, song.key, 4, velocity=0.6), 0).play(
        melody(centre, song.key, 4, velocity=0.68), 8
    )
    right.play(melody(again, song.key, 4, velocity=0.6), 16).play(
        melody("5'q 3'q 1'h | 1'q 7q 5h | 2'w | 5w", song.key, 4, velocity=0.5), 24
    )
    song.tempo_points = [
        (0, 62), (6, 69), (14, 66), (28, 70), (31.5, 58), (34, 68), (48, 73), (60, 66), (63.5, 54),
        (66, 66), (80, 70), (92, 64), (96, 52), (104, 44),
    ]  # fmt: skip
    song.shape((0, -3), (8, 0), (13, 4), (16, -2), (21, 2), (24, -3), (28, -6))
    return song
