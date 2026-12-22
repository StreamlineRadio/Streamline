"""Ambient: long notes, big rooms, no drums. These have the slow intros and fades that crossfades need."""

from instruments import (
    bell_synth,
    choir_pad,
    felt_piano,
    glass_pad,
    harp,
    horns,
    kalimba,
    marimba,
    sea,
    soft_lead,
    solo_cello,
    strings,
    sub_bass,
    vibraphone,
    warm_pad,
)
from notation import arpeggio, bass, chart, melody, pads
from song import Song


def floating(name: str, bpm: float, in_key: str, loudness: float = -14, **settings) -> Song:
    return Song(name, bpm, in_key, balance="airy", room="cathedral", glue=0.4, loudness=loudness, **settings)


def white_night() -> Song:
    song = floating("White Night", 60, "D lydian", loudness=-20, echo_beats=1.5)
    harmony = chart("Dmaj9 | % | E/D | % | Bm9 | % | F#m7 | %")
    turn = chart("Gmaj7 | % | Amaj7 | % | Bm9 | % | E9sus4 | E")

    glass = song.add_part("glass", glass_pad, -21, room=0.6)
    choir = song.add_part("choir", choir_pad, -27, room=0.7)
    sub = song.add_part("sub", sub_bass, -28, room=0)
    for bar, part in ((0, harmony), (8, harmony), (16, turn), (24, harmony)):
        glass.play(pads(part, 54, 76), bar)
        sub.play(bass(part, "1w", 33, velocity=0.6), bar)
    choir.play(pads(turn, 57, 74, 3), 16).play(pads(harmony, 57, 74, 3), 24).volume(
        (16, -10), (20, 0), (28, 0), (32, -14)
    )

    first = "rh. 5q | 3'h. 2'q | rh 7q 6q | 4w | rh 1'q 2'q | 3'h. 5'q | 5'h 2'h | 7w"
    second = "rh 5q 7q | 2'h 3'h | rh 2'q 7q | 6h 4h | rh 6q 1'q | 5'h. 3'q | 2'w | rh 5h"
    # Over the turn the fourth is natural, so the melody keeps away from it.
    third = "rq 3'q 2'h | 1'w | rq 5q 7h | 3'w | rq 1'q 3'q 5'q | 5'h 3'h | 2'w | 7w"
    keys = song.lead("piano", felt_piano, -19, room=0.55, echo=0.25)
    keys.play(melody(first, song.key), 0).play(melody(second, song.key), 8)
    keys.play(melody(third, song.key), 16).play(melody(first, song.key), 24)
    bells = song.add_part("bells", bell_synth, -31, room=0.8, echo=0.4, pan=0.4)
    bells.play(arpeggio(harmony, ". . 7 . . . . 5 . . . 6 . . . .", 1.0, 60, 78), 8)
    bells.play(arpeggio(harmony, ". . 7 . . . . 5 . . . 6 . . . .", 1.0, 60, 78), 24)
    song.slow_down(29, 32, 0.75)
    song.shape((0, -3), (12, -1), (20, 3), (26, 0), (33, -3))
    return song


def low_tide_estuary() -> Song:
    """Three and a half minutes that arrive and leave slowly."""
    song = floating("Low Tide (estuary)", 66, "F major", echo_beats=1.0)
    out_going = chart("Fmaj9 | % | Cadd9/E | % | Dm9 | % | Bbmaj9 | %")
    in_coming = chart("Bbmaj9 | % | Am7 | % | Gm9 | % | C9sus4 | %")
    order = [out_going, out_going, in_coming, out_going, in_coming, out_going, out_going]

    water = song.add_part("sea", sea, -29, room=0.3)
    wave = melody("1www", song.key, beats_per_bar=12)
    water.play(wave, 0, times=18).play(wave, 1.5, times=18)
    choir = song.add_part("choir", choir_pad, -20, room=0.5)
    strand = song.add_part("harp", harp, -23, room=0.45, echo=0.3, pan=-0.2)
    sub = song.add_part("sub", sub_bass, -23, room=0)
    haze = song.add_part("strings", strings, -24, room=0.5)
    for section, harmony in enumerate(order):
        bar = section * 8
        choir.play(pads(harmony, 53, 72), bar)
        sub.play(bass(harmony, "1w", 29, velocity=0.6), bar)
        if section >= 1:
            strand.play(arpeggio(harmony, "0 2 4 3 5 4 2 1", 0.5, 53, 70, ring=3), bar)
        if section >= 3:
            haze.play(pads(harmony, 65, 84, 3), bar)
    choir.volume((0, -16), (6, 0), (56, 0))
    haze.volume((24, -14), (32, 0), (56, 0))

    first = "3w | 2h 1h | 5w | 3h 2h | 1h. 3q | 5w | 6h 5h | 3w"
    second = "6h 1'h | 2'w | 3'h 2'h | 7w | 6h 1'h | 3'w | 2'h. 1'q | 2'w"
    cello = song.lead("cello", solo_cello, -19, room=0.45)
    cello.play(melody(first, song.key, 3), 8).play(melody(second, song.key, 3), 16)
    cello.play(melody(second, song.key, 3), 32).play(melody(first, song.key, 3), 40)
    song.lead("lead", soft_lead, -23, room=0.6, echo=0.3).play(melody(first, song.key, 5), 24)
    song.fade_out(48, 56)
    return song


def slow_wave() -> Song:
    """Two mallet patterns of five and seven notes that drift apart and meet again."""
    song = floating("Slow Wave", 100, "E major")
    harmony = chart("Emaj9 | % | % | % | C#m9 | % | % | % | Amaj9 | % | % | % | F#m9 | % | B9sus4 | %")

    fives = song.add_part("marimba", marimba, -21, room=0.25, pan=-0.35)
    sevens = song.add_part("kalimba", kalimba, -22, room=0.3, pan=0.35)
    fives.play(arpeggio(harmony, "0 2 4 1 3", 0.5, 56, 73), 0, times=3)
    sevens.play(arpeggio(harmony, "4 1 3 0 5 2 3", 0.5, 59, 76), 16, times=2)
    low = song.add_part("low marimba", marimba, -21, room=0.2)
    low.play(bass(harmony, "1q. 1q. 5q", 40), 16, times=2)
    glass = song.add_part("glass", glass_pad, -25, room=0.5)
    glass.play(pads(harmony, 54, 74), 0, times=3).volume((0, -18), (12, 0), (48, 0))
    sub = song.add_part("sub", sub_bass, -24, room=0)
    sub.play(bass(harmony, "1w", 28), 16, times=2)

    line = (
        "3'w | 2'h 7h | 5w | rw | 3'w | 5'h 2'h | 1'w | rw | "
        "3'w | 7h 1'h | 2'w | rw | 1'h 3'h | 2'w | 6h 1'h | 5w"
    )
    tune = song.lead("vibes", vibraphone, -20, room=0.4, echo=0.2)
    tune.play(melody(line, song.key, 4), 16, times=2)
    last = chart("Emaj9 | %")
    glass.play(pads(last, 54, 74), 48)
    low.play(bass(last, "1w", 40), 48)
    tune.play(melody("3'w | rw", song.key, 4), 48)
    song.slow_down(46, 49, 0.8)
    return song


def untitled_sketch() -> Song:
    song = floating("Untitled Sketch", 56, "C# minor", echo_beats=1.0)
    harmony = chart("C#m9 | Amaj9 | F#m9 | G#7sus4 G#7")
    away = chart("Emaj9 | B/D# | Amaj9 | F#m9 | C#m9 | Amaj9 | F#m9 G#7 | C#m9")

    haze = song.add_part("pad", warm_pad, -21, room=0.5)
    haze.play(pads(harmony, 52, 73), 0, times=2).play(pads(away, 52, 73), 8)
    bells = song.add_part("bells", bell_synth, -24, room=0.6, echo=0.35, pan=0.2)
    bells.play(arpeggio(harmony, "0 4 2 5 3 6 4 2", 0.5, 56, 76), 4)
    bells.play(arpeggio(away, "0 4 2 5 3 6 4 2", 0.5, 56, 76), 8)
    sub = song.add_part("sub", sub_bass, -23, room=0)
    sub.play(bass(harmony, "1w", 25), 4).play(bass(away, "1h 1h", 25), 8)
    line = "3'h. 2'q | 7h 5h | 6h 4h | 5w | 5'h 3'q 1'q | 3'h 1'h | 1'q 3'q 2'q #7q | 1'w"
    song.lead("lead", soft_lead, -19, room=0.5, echo=0.25).play(melody(line, song.key, 4), 8)
    song.lead("piano", felt_piano, -20, room=0.5).play(
        melody("5h 3h | 5h 1'h | 1'h 6h | 4h #7h", song.key), 4
    )
    song.slow_down(13, 16, 0.7)
    return song


def first_light_over_the_reservoir() -> Song:
    song = floating("First Light over the Reservoir", 63, "Bb major")
    harmony = chart("Bbadd9 | Gm7 | Ebmaj7 | F7sus4 F | Gm7 | Ebmaj9 | F9sus4 | Bbadd9 | %")
    section = song.add_part("strings", strings, -18, room=0.4)
    section.play(pads(harmony, 53, 74, 4), 0).volume((0, -10), (6, 0), (7, 0), (9, -4))
    song.add_part("basses", strings, -21, room=0.3).play(bass(harmony, "1w", 34), 0)
    line = "rh 5h | 3'h. 2'q | 1'h 7q 5q | 1'h 7h | 2'h 3'h | 5'h. 4'q | 4'h 2'h | 3'w | 1'w"
    song.lead("horns", horns, -18, room=0.45).play(melody(line, song.key, 3), 0)
    song.add_part("harp", harp, -25, room=0.4).play(arpeggio(harmony, "0 1 2 3 4 5 6 7", 0.5, 53, 70), 0)
    song.slow_down(6, 8, 0.8)
    return song
