"""Small orchestra: strings, winds, horns, harp and percussion, written in sections that grow."""

from instruments import (
    brass,
    celesta,
    choir_pad,
    clarinet,
    flute,
    glockenspiel,
    harp,
    horns,
    oboe,
    pizzicato,
    short_strings,
    solo_cello,
    solo_violin,
    strings,
)
from notation import arpeggio, bass, chart, comp, harmonised, key, melody, pads
from song import Song


def hall(name: str, bpm: float, in_key: str, **settings) -> Song:
    settings = {"room": "hall", "balance": "natural", "glue": 0.4} | settings
    return Song(name, bpm, in_key, **settings)


def cartographers_daughter() -> Song:
    """An overture of three minutes, from a lone horn to everybody and back."""
    song = hall("The Cartographer's Daughter", 96, "D minor", loudness=-18)
    dark = chart("Dm | Bb | F/A | C | Gm | Dm/F | A7sus4 | A7")
    journey = chart("Dm | C/E | F | Bb | Gm | Dm | Eb | A7")
    # The same map in daylight: D major.
    bright = chart("D | A/C# | Bm | G | D/F# | G | A7sus4 | A7")

    theme = "1h. 5q | 4q. 3e 1h | 3'h. 1'q | 2'q. 1'e 7h | 4'h 2'h | 1'h 6q. 5e | 5q 6q 7q 1'q | #7w"
    sail = "5'q. 4'e 3'q 1'q | 2'h 5'h | 5'q. 4'e 3'q 5'q | 6'h 4'h | 5'q. 4'e 2'q 7q | 1'h 5'h | 4'q. 3'e b2'q 4'q | 2'h #7h"
    horn = song.lead("horns", horns, -18.5, room=0.4)
    violins = song.lead("violins", strings, -18, room=0.35)
    low = song.add_part("basses", strings, -20, room=0.25)
    middle = song.add_part("violas", strings, -22, room=0.35)
    motor = song.add_part("spiccato", short_strings, -21, room=0.3, pan=-0.2)

    horn.play(melody(theme, song.key, 3), 2)
    middle.play(pads(chart("Dm | %"), 50, 69, 3), 0).play(pads(dark, 50, 69, 3), 2)
    low.play(bass(chart("Dm | %"), "1w", 38), 0).play(bass(dark, "1w", 38), 2)
    reed = song.lead("oboe", oboe, -19, room=0.35)
    reed.play(melody(theme, song.key, 4), 10)
    middle.play(pads(dark, 50, 69), 10)
    low.play(bass(dark, "1h 1h", 38), 10)
    song.add_part("harp", harp, -24, room=0.35, pan=0.3).play(
        arpeggio(dark, "0 1 2 3 4 5 4 3", 0.5, 50, 67), 10
    ).play(arpeggio(journey, "0 2 1 3 2 4 3 5", 0.5, 50, 67), 34)

    gallop = "x.xxx.xx x.xxx.xx"
    for bar in (18, 26):
        motor.play(comp(journey, gallop, 50, 69, 3), bar)
        low.play(bass(journey, "1q. 1e 1q 5q", 38), bar)
    violins.play(melody(sail, song.key, 4), 18).play(melody(sail, song.key, 4), 26)
    violins.play(melody(sail, song.key, 5), 26, volume=0.7)
    horn.play(pads(journey, 53, 69, 3), 26)

    # The still middle.
    cello = song.lead("cello", solo_cello, -18.5, room=0.4)
    cello.play(melody(sail, song.key, 3), 34)
    middle.play(pads(journey, 55, 74), 34)
    choir = song.add_part("choir", choir_pad, -23, room=0.5)
    choir.play(pads(dark, 57, 74, 3), 42)
    motor.play(comp(dark, "x...x... x...x...", 50, 69, 3), 42)
    low.play(bass(dark, "1w", 38), 42)
    horn.play(melody(theme, song.key, 3), 42)

    day = key("D major")
    sunny = "1'h. 5'q | 5'q. 4'e 2'h | 3'h. 2'q | 1'q. 2'e 4'h | 5'h 3'h | 6'q. 5'e 4'q 1'q | 2'h 5'q 4'q | 2'h 7h"
    trumpets = song.lead("brass", brass, -18, room=0.3)
    for bar in (50, 58):
        motor.play(comp(bright, gallop, 50, 69, 3), bar)
        low.play(bass(bright, "1q. 1e 1q 5q", 38), bar)
        violins.play(melody(sunny, day, 4), bar)
        middle.play(pads(bright, 54, 74), bar)
    trumpets.play(melody(sunny, day, 4), 58)
    violins.play(melody(sunny, day, 5), 58, volume=0.7)
    end = chart("Gm6/D | D | Gm6/D | D | %")
    middle.play(pads(end, 54, 74), 66)
    low.play(bass(end, "1w", 38), 66)
    horn.play(melody("4'h 2'h | 1'w | 4'h 6h | 1'w | rw", song.key, 3), 66)

    drums = song.drums("orchestra", 0, room=0.35)
    drums.play({"timpani": "x....... ........", "drum": "x....... ........"}, 2, 1, volume=0.7)
    drums.play({"timpani": "x....... x.....x.", "snare": "x..xx.x. x..xx.xx"}, 26, 8)
    drums.play({"timpani": "x....... ........"}, 42, 8)
    drums.play(
        {"timpani": "x.....x. x...x...", "drum": "x....... ........", "snare": "x..xx.x. x..xx.xx"}, 50, 16
    )
    drums.play({"triangle": "x....... x......."}, 58, 8)
    drums.hit("timpani", 69, 0.9)
    for bar in (24.6, 48.6, 56.6):
        drums.hit("swell", bar, 0.8)
    for bar in (26, 50, 58, 67):
        drums.hit("crash", bar, 0.7)
    song.slow_down(65, 69, 0.75)
    song.shape(
        (0, -7),
        (10, -6),
        (17, -2),
        (26, 1),
        (33, 1),
        (35, -5),
        (42, -6),
        (49, 0),
        (50, 1),
        (58, 4),
        (66, 3),
        (71, -4),
    )
    return song


def clockwork_market() -> Song:
    song = hall("Clockwork Market", 126, "G minor", room="studio")
    stall = chart("Gm | D7/F# | Gm | Cm | Gm/D | A7b9 | D7 | Gm")
    square = chart("Bb | F/A | Gm | Dm | Eb | Bb/D | Cm6 | D7")

    plucks = song.add_part("pizzicato", pizzicato, -19, room=0.2, pan=-0.2)
    low = song.add_part("low pizzicato", pizzicato, -20, room=0.15, pan=0.15)
    order = [(4, stall), (12, stall), (20, square), (28, stall), (36, square), (44, stall)]
    for bar, harmony in order:
        plucks.play(comp(harmony, "..x...x. ..x...x.", 58, 75, 3), bar)
        low.play(bass(harmony, "1q 5,q 1q 5,q", 43), bar)
    low.play(bass(chart("Gm | %"), "1q 5,q 1q 5,q", 43), 0, 2)
    drums = song.drums("orchestra", 0, room=0.2)
    drums.play({"block": "x...o... x...o..."}, 2, 50)

    tick = (
        "1'e 1's 1's 2'e 1'e 5e 3e 1q | 2e 5e 2'e 5'e 4'e 2'e #7q | 3'e 3's 3's 4'e 3'e 1'e 5e 3q | 1'e 3'e 6'e 5'e 4'q 1'q | "
        "5'e 3'e 1'e 5e 3'e 1'e 5e 3e | 2'e #4e 6e 2'e b3'q #4q | #7e 2'e 5'e 4'e 2'e 1'e #7e 6e | 1'q 5q 1'q rq"
    )
    stroll = "5'q. 3'e 7h | 4'q. 2'e 7h | 3'q 2'e 1'e 5h | 5'q 4'e 2'e 7h | 6'q. 5'e 3'q 1'q | 5'q. 4'e 3'h | 4'e 3'e 1'e 6e 4q 6q | 5q #7q 2'q 4'q"
    sparkle = song.lead("celesta", celesta, -18.5, room=0.3)
    sparkle.play(melody(tick, song.key, 5), 4).play(melody(tick, song.key, 5), 28)
    reed = song.lead("clarinet", clarinet, -18.5, room=0.25)
    reed.play(melody(tick, song.key, 4), 12).play(melody(stroll, song.key, 4), 20).play(
        melody(tick, song.key, 4), 44
    )
    air = song.lead("flute", flute, -19, room=0.3)
    air.play(melody(stroll, song.key, 5), 36).play(melody(tick, song.key, 5), 44)
    warm = song.add_part("strings", strings, -24, room=0.3)
    warm.play(pads(square, 58, 75, 3), 20).play(pads(square, 58, 75, 3), 36)
    drums.play({"triangle": "x....... ........", "tambourine": "....x... ....x..."}, 20, 8)
    drums.play({"triangle": "x....... ........", "tambourine": "....x... ....x..."}, 36, 8)
    drums.play({"timpani": "x....... x......."}, 44, 7, volume=0.6)
    end = chart("Gm")
    plucks.play(comp(end, "x...x... x.......", 58, 75, 3), 52)
    low.play(bass(end, "1q 5,q 1h", 43), 52)
    sparkle.play(melody("5'e 3'e 1'q 1''q rq", song.key, 4), 52)
    drums.play({"timpani": "........ x......."}, 52)
    song.shape((0, -1), (12, -1), (20, -2), (28, 0), (44, 2), (52, 2))
    return song


def elegie_pour_une_ile() -> Song:
    song = hall("Élégie pour une île", 58, "B minor")
    lament = chart("Bm | Em/B | F#7/A# | Bm | G | D/F# | Em7 | F#7sus4 F#7")
    memory = chart("D | A/C# | Bm7 | F#m/A | Gmaj7 | D/F# | Em9 | A7sus4 A7")
    end = chart("G | Em6 | Bm | %")
    section = song.add_part("strings", strings, -20, room=0.4)
    low = song.add_part("basses", strings, -20, room=0.3)
    for bar, harmony in ((0, lament), (8, memory), (16, lament)):
        section.play(pads(harmony, 54, 72), bar)
        low.play(bass(harmony, "1w", 35), bar)
    section.play(pads(end, 54, 72), 24)
    low.play(bass(end, "1w", 35), 24)
    section.volume((0, -8), (4, -3), (8, 0), (15, 2), (18, -2), (24, -5), (28, -10))
    first = "5h. 4q | 3q. 4e 1h | 1'h #7h | 1'h. rq | 3'h 2'q 1'q | 7q. 1'e 5h | 6q 1'q 4'q 3'q | 1'h #7h"
    second = "5'h 3'h | 4'q. 3'e 2'h | 1'q. 2'e 5'h | 5'q 4'q 2'h | 6'h. 5'q | 3'q. 4'e 5'h | 4'q 6'q 5'q 4'q | 3'h 2'h"
    third = "5'h. 4'q | 3'q. 4'e 1'h | 2'h 1'q #7q | 3'h. rq | 5'h 3'q 6q | 7q. 1'e 5'h | 4'q 3'q 1'q 6q | 1'h #7h"
    cello = song.lead("cello", solo_cello, -17.5, room=0.38)
    cello.play(melody(first, song.key, 3), 0).play(melody(third, song.key, 3), 16)
    violin = song.lead("violin", solo_violin, -18, room=0.42)
    violin.play(melody(second, song.key, 4), 8).play(
        melody("3'h 6h | 4'h 3'q 2'q | 1'w | rw", song.key, 4), 24
    )
    song.add_part("harp", harp, -26, room=0.45).play(arpeggio(memory, "0 1 2 3 4 3 2 1", 0.5, 50, 67), 8)
    song.slow_down(23, 27, 0.7)
    song.shape((0, -6), (8, -2), (14, 3), (16, -2), (21, 2), (24, -4), (28, -8))
    return song


def winter_carousel() -> Song:
    song = hall("Winter Carousel", 170, "F major", beats_per_bar=3)
    turn_a = chart("F | % | C7/E | % | Gm7 | C7 | F | % | Dm | % | Am | % | Bb | C7 | F | %", 3)
    turn_b = chart("Bb | % | F/A | % | Gm7 | C7 | F | F7 | Bb | Bdim7 | F/C | D7 | G7 | % | C7sus4 | C7", 3)

    plucks = song.add_part("pizzicato", pizzicato, -21, room=0.25)
    low = song.add_part("basses", pizzicato, -20, room=0.2)
    order = [(4, turn_a), (20, turn_b), (36, turn_a), (52, turn_b), (68, turn_a)]
    vamp = chart("F | %", 3)
    low.play(bass(vamp, "1q rh", 41, 3), 0, 2)
    plucks.play(comp(vamp, ".xx", 57, 74, 3, steps_per_beat=1), 0, 2)
    for bar, harmony in order:
        low.play(bass(harmony, "1q rh", 41, 3), bar)
        plucks.play(comp(harmony, ".xx", 57, 74, 3, steps_per_beat=1), bar)

    ride = (
        "5q 1'q 3'q | 5'h 3'q | 5'q. 4'e 2'q | 7h. | 4'q 2'q 6q | 7q 2'q 4'q | 3'h 1'q | 5h. | "
        "6q 1'q 3'q | 6'h 3'q | 5'q. 4'e 3'q | 7h. | 4'q 3'q 2'q | 5'q 2'q 7q | 1'h. | rh."
    )
    whirl = (
        "6'h 4'q | 6'q 5'q 4'q | 5'h 3'q | 1'h. | 2'q 4'q 6'q | 5'q 4'q 2'q | 3'h 5'q | b7'h. | "
        "6'h 4'q | #4'q 6'q 1''q | 1''h 5'q | #1''h 6'q | 7'h 5'q | 4'h 2'q | 5'h 4'q | 2'h 7q"
    )
    bells = song.lead("glockenspiel", glockenspiel, -20, room=0.35, pan=0.2)
    bells.play(melody(ride, song.key, 5, 3), 4)
    high = song.lead("strings", strings, -18, room=0.35)
    high.play(melody(whirl, song.key, 4, 3), 20).play(melody(ride, song.key, 4, 3), 36).play(
        melody(whirl, song.key, 4, 3), 52
    )
    air = song.lead("flute", flute, -20, room=0.35)
    air.play(harmonised(melody(ride, song.key, 5, 3), song.key, 2), 36)
    air.play(melody(ride, song.key, 5, 3), 68)
    section = song.add_part("horns", horns, -22, room=0.35)
    section.play(pads(turn_b, 53, 70, 3), 52).play(pads(turn_a, 53, 70, 3), 68)
    high.play(melody(ride, song.key, 4, 3), 68)
    bells.play(melody(ride, song.key, 5, 3), 68)
    drums = song.drums("orchestra", 0, room=0.3)
    drums.play({"triangle": "x..... x....."}, 20, 16, steps_per_beat=2)
    drums.play(
        {"timpani": "x.....", "snare": "..x.x.", "triangle": "x....."}, 52, 32, steps_per_beat=2, volume=0.8
    )
    for bar in (20, 52, 68):
        drums.hit("crash", bar, 0.5)
    end = chart("Bb | C7 | F | %", 3)
    high.play(melody("6'q 5'q 4'q | 5'q 4'q 7q | 1'h. | 1''q rh", song.key, 4, 3), 84)
    plucks.play(comp(end, ".xx", 57, 74, 3, steps_per_beat=1), 84, 1)
    low.play(bass(end, "1q rh", 41, 3), 84)
    drums.hit("timpani", 86, 0.8)
    drums.hit("timpani", 87, 0.9)
    song.slow_down(83, 86, 0.75)
    song.shape((0, -1), (20, 0), (36, -1), (52, 1), (68, 2))
    return song


def harbour_at_daybreak() -> Song:
    """One figure that never stops, while the orchestra gets out of bed around it."""
    song = hall("Harbour at Daybreak", 88, "Eb major")
    harmony = chart("Ebadd9 | % | Cm7 | % | Abmaj7 | % | Bb7sus4 | Bb")
    wake = chart("Abmaj7 | Bb/Ab | Gm7 | Cm7 | Fm9 | Abmaj7 | Bb7sus4 | Bb7")
    figure = song.add_part("harp", harp, -21, room=0.35, pan=-0.2)
    figure.play(arpeggio(harmony, "0 2 4 3 5 4 2 3", 0.5, 51, 68), 0, 2).play(
        arpeggio(wake, "0 2 4 3 5 4 2 3", 0.5, 51, 68), 16
    )
    figure.play(arpeggio(harmony, "0 2 4 3 5 4 2 3", 0.5, 51, 68), 24)
    middle = song.add_part("strings", strings, -21, room=0.4)
    middle.play(pads(harmony, 55, 74), 0, 2).play(pads(wake, 55, 74), 16).play(pads(harmony, 55, 74), 24)
    middle.volume((0, -14), (8, -5), (16, -2), (24, 0), (32, 0), (36, -4))
    low = song.add_part("basses", strings, -20, room=0.3)
    low.play(bass(harmony, "1w", 36), 8).play(bass(wake, "1w", 36), 16).play(bass(harmony, "1h. 5q", 36), 24)
    call = "rh 5h | 1'h. 2'q | 3'h 5'q 2'q | 3'w | 1'h 3'q 5'q | 5'h. 3'q | 4'h 1'q 2'q | 2'w"
    gulls = "3'q. 4'e 5'q 1''q | 7'h 5'h | 5'q. 4'e 2'h | 3'h. rq | 1'q 3'q 5'q 6'q | 5'q. 3'e 1'h | 4'q 5'q 6'h | 5'h 4'h"
    horn = song.lead("horn", horns, -18.5, room=0.45)
    air = song.lead("flute", flute, -19, room=0.4)
    air.play(melody(call, song.key, 5), 8).play(melody(gulls, song.key, 4), 16)
    horn.play(melody(call, song.key, 3), 24)
    high = song.lead("violins", strings, -19, room=0.4)
    high.play(melody(call, song.key, 5), 24)
    drums = song.drums("orchestra", -1, room=0.4)
    drums.play({"timpani": "x....... ......xx"}, 24, 7, volume=0.7)
    drums.hit("swell", 23.2, 0.8)
    drums.hit("crash", 24, 0.6)
    bells = song.add_part("celesta", celesta, -25, room=0.4, pan=0.3)
    bells.play(arpeggio(wake, "6 . 5 . 7 . 4 .", 0.5, 60, 77), 16).play(
        arpeggio(harmony, "6 . 5 . 7 . 4 .", 0.5, 60, 77), 24
    )
    end = chart("Abmaj7 | Fm7 | Ebadd9 | %")
    middle.play(pads(end, 55, 74), 32)
    low.play(bass(end, "1w", 36), 32)
    figure.play(arpeggio(end, "0 2 4 3 5 4 2 3", 0.5, 51, 68), 32)
    air.play(melody("5'h 3'h | 1'q 2'q 4'h | 5'w | rw", song.key, 4), 32)
    song.slow_down(32, 35, 0.72)
    return song
