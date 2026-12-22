"""Drum and bass: fast breaks on top, everything else at half the speed."""

from instruments import (
    electric_piano,
    felt_piano,
    flute,
    glass_pad,
    organ,
    piano,
    pluck_synth,
    reese_bass,
    soft_lead,
    square_lead,
    strings,
    sub_bass,
    talking_lead,
    vibraphone,
    warm_pad,
)
from notation import arpeggio, bass, chart, comp, melody, pads
from song import Song

TWO_STEP = {"kick": "x....... ..x.....", "snare": "....x... ....x...", "hat": "x.x.x.x. x.x.x.x."}
ROLLING = {
    "kick": "x.x..... ..x..x..",
    "snare": "....x..o .o..x..o",
    "hat": "x.x.x.x. x.x.x.x.",
    "ride": "x...x... x...x...",
}


def fast(name: str, bpm: float, in_key: str, **settings) -> Song:
    settings = {"room": "plate", "balance": "club"} | settings
    return Song(name, bpm, in_key, **settings)


def kite_season() -> Song:
    song = fast("Kite Season", 172, "F minor")
    harmony = chart("Fm9 | % | Dbmaj9 | % | Abmaj9 | % | Ebadd9 | C7#5")

    keys = song.add_part("keys", electric_piano, -21, room=0.25, pan=-0.15)
    keys.play(comp(harmony, "x-----x. ....x---", 53, 73), 0, 4).play(
        comp(harmony, "x-----x. ....x---", 53, 73), 40, 4
    )
    haze = song.add_part("pad", warm_pad, -23, room=0.4)
    haze.play(pads(harmony, 53, 73), 8, 8)
    low = song.add_part("bass", reese_bass, -18, room=0)
    low.play(bass(harmony, "1h re 1e 5q | 1h. 7,q", 29), 16, 2).play(
        bass(harmony, "1h re 1e 5q | 1h. 7,q", 29), 40, 4
    )
    first = "re 5e 1'q 2'q 3'q | 5'h. 3'q | 3'q. 2'e 1'h | 5h rh | re 3'e 5'q 7'q 5'q | 4'h 2'h | 2'h. 1'e 7e | #7h. 5q"
    second = "re 5e 1'q 2'q 3'q | 5'h 7'q 5'q | 3'q. 5'e 1''h | 7'q 5'q 3'h | re 3'e 5'q 7'q 5'q | 4'h 3'q 2'q | 2'h 4'h | #7h 3'q 5'q"
    tune = song.lead("lead", soft_lead, -19, room=0.3, echo=0.28)
    tune.play(melody(first, song.key, 4), 16).play(melody(second, song.key, 4), 24)
    song.lead("piano", felt_piano, -19, room=0.4, echo=0.25).play(melody(first, song.key, 5), 32)
    tune.play(melody(f"{first} | {second}", song.key, 4), 40, 2)

    drums = song.drums("breaks", 0.5, room=0.1)
    drums.play({"hat": "x.x.x.x. x.x.x.x."}, 8, 8)
    drums.play({"snare": "x...x... x.x.xxxx"}, 15)
    drums.play(TWO_STEP, 16, 8)
    drums.play(ROLLING, 24, 8)
    drums.play({"shaker": "xoxoxoxo xoxoxoxo"}, 32, 8)
    drums.play({"snare": "x...x... x.x.xxxx"}, 39)
    drums.play(ROLLING, 40, 32)
    for bar in (16, 24, 40, 56):
        drums.hit("crash", bar, 0.6)
    end = chart("Fm9 | %")
    haze.play(pads(end, 53, 73), 72)
    low.play(bass(end, "1w", 29), 72)
    keys.play(pads(end, 53, 73), 72)
    drums.hit("kick", 72)
    return song


def desert_wind() -> Song:
    """A long one: half a minute of air before the drums, and a fade after them."""
    song = fast("Desert Wind", 174, "D minor", room="hall", echo_beats=1.5)
    open_sky = chart("Dm9 | % | % | % | Bbmaj9 | % | % | % | Gm9 | % | % | % | A7sus4 | % | A7 | %")
    landing = chart("Gm9 | % | % | % | A7sus4 | % | A7 | %")
    moving = chart("Dm9 | % | Fmaj7 | % | Gm9 | % | Bbmaj7 | A7sus4")

    haze = song.add_part("glass", glass_pad, -21, room=0.45)
    haze.play(pads(open_sky, 53, 74), 0, 2).play(pads(landing, 53, 74), 32).play(pads(open_sky, 53, 74), 72)
    warm = song.add_part("pad", warm_pad, -22, room=0.35)
    warm.play(pads(moving, 53, 74), 40, 4).play(pads(moving, 53, 74), 88, 6)
    drops = song.add_part("pluck", pluck_synth, -23, room=0.3, echo=0.35, pan=0.25)
    ripple = "0 3 2 4 1 3 5 2"
    drops.play(arpeggio(open_sky, ripple, 0.5, 57, 76), 16).play(arpeggio(landing, ripple, 0.5, 57, 76), 32)
    drops.play(arpeggio(moving, ripple, 0.5, 57, 76), 88, 6)
    drops.sweep((16, 400), (40, 3_000), (136, 3_000))
    low = song.add_part("bass", sub_bass, -17.5, room=0)
    low.play(bass(open_sky, "1w", 26, velocity=0.6), 16).play(bass(landing, "1w", 26, velocity=0.6), 32)
    low.play(bass(moving, "1q. 1e rq 5q | 1h. 8q", 26), 40, 4)
    low.play(bass(moving, "1q. 1e rq 5q | 1h. 8q", 26), 88, 6)
    growl = song.add_part("reese", reese_bass, -22, room=0.05)
    growl.play(bass(moving, "1w", 38), 56, 2).play(bass(moving, "1w", 38), 104, 4)

    call = "rq 5q 1'h | 2'q 3'h. | 5'h. 4'q | 3'h 2'h | 1'w | 6h 1'h | 3'w | rw | rq 4'q 5'h | 6'q 5'h. | 3'h. 2'q | 1'w | 2'w | 4'h 5'h | 2'h #7h | rw"
    short_call = "5'q. 4'e 3'q 1'q | 2'h 5h | 3'q. 4'e 5'q 3'q | 1'h. rq | 3'q. 2'e 1'q 6q | 4'h 3'h | 2'q 1'q 6h | 5h 2'h"
    reed = song.lead("flute", flute, -18.5, room=0.4, echo=0.25)
    reed.play(melody(call, song.key, 4), 16).play(melody(short_call, song.key, 4), 48, 3)
    reed.play(melody(call, song.key, 4), 72).play(melody(short_call, song.key, 4), 104, 4)

    drums = song.drums("breaks", 0.5, room=0.12)
    drums.play({"shaker": "x...o... x...o..."}, 24, 16)
    drums.play({"ride": "x...x... x...x..."}, 32, 8)
    drums.hit("riser", 37.2)
    drums.play(TWO_STEP | {"low_conga": "......x. ....x..."}, 40, 16)
    drums.play(ROLLING | {"conga": "..x..x.. x..x..x."}, 56, 16)
    drums.play({"shaker": "x...o... x...o..."}, 72, 16)
    drums.hit("riser", 85.2)
    drums.play(TWO_STEP | {"low_conga": "......x. ....x..."}, 88, 16)
    drums.play(ROLLING | {"conga": "..x..x.. x..x..x."}, 104, 32)
    for bar in (40, 56, 88, 104):
        drums.hit("crash", bar, 0.6)
    song.fade_out(122, 136)
    return song


def paper_gliders_at_dawn() -> Song:
    song = fast("Paper Gliders at Dawn", 170, "G major", balance="natural")
    harmony = chart("Cmaj9 | % | Bm7 | E7b9 | Am9 | % | D13 | %")
    turn = chart("Em9 | % | A13 | % | Cmaj9 | % | D9sus4 | D7")

    hands = song.add_part("piano", piano, -20, room=0.2)
    ripple = "0 2 1 3 2 4 3 1"
    hands.play(arpeggio(harmony, ripple, 0.5, 55, 74, ring=1.6), 0, 2).play(
        comp(harmony, "x--x--x- .x-..x--", 55, 74), 16, 2
    )
    hands.play(arpeggio(turn, ripple, 0.5, 55, 74, ring=1.6), 32, 2).play(
        comp(harmony, "x--x--x- .x-..x--", 55, 74), 48, 2
    )
    low = song.add_part("bass", sub_bass, -17.5, room=0)
    line = "1q. 1e rq 5e 8e | 1q. 5e 1h"
    low.play(bass(harmony, line, 28), 8, 3).play(bass(turn, "1h. 5q", 28), 32, 2).play(
        bass(harmony, line, 28), 48, 2
    )
    high = song.add_part("strings", strings, -22, room=0.35)
    high.play(pads(turn, 64, 83, 3), 32, 2).play(pads(harmony, 64, 83, 3), 48, 2).volume(
        (32, -12), (40, 0), (64, 0)
    )

    first = "3'q. 5'e 7'q 5'q | 3'h 2'e 1'e 6q | 2'h. 7q | #1'h 3'h | 1'q. 3'e 5'q 4'q | 3'h 1'h | 3'q. 2'e 7h | 6q 7q 2'h"
    second = "3'q. 5'e 7'q 5'q | 6'h 5'e 3'e 1'q | 2'h 5'q 4'q | 3'h #1'h | 1'q. 3'e 5'q 6'q | 7'h 5'h | 4'q. 2'e 7h | 6q 7q 5h"
    slow = "3'h 5'h | 7'h. 6'q | 6'h 3'h | 2'w | 5'h. 3'q | 1'h 6h | 2'h 1'h | 7h 2'h"
    vibes = song.lead("vibes", vibraphone, -18.5, room=0.25, echo=0.22)
    vibes.play(melody(f"{first} | {second}", song.key, 4), 16).play(
        melody(f"{first} | {second}", song.key, 4), 48
    )
    reed = song.lead("flute", flute, -19, room=0.35, echo=0.2)
    reed.play(melody(slow, song.key, 4), 32, 2)

    drums = song.drums("breaks", 0, room=0.12)
    drums.play({"hat": "x...x... x...x...", "rim": "....x... ....x..."}, 8, 8)
    drums.play(ROLLING | {"snare": "....x..o .o..x..."}, 16, 16)
    drums.play(
        {"rim": "....x... ....x...", "shaker": "x.xxx.xx x.xxx.xx", "kick": "x....... ..x....."}, 32, 16
    )
    drums.play(ROLLING | {"snare": "....x..o .o..x..."}, 48, 16)
    for bar in (16, 48):
        drums.hit("crash", bar, 0.5)
    end = chart("Gmaj9 | % | %")
    hands.play(arpeggio(end, "0 1 2 3 4 5 6 7 6 5 4 3", 0.5, 50, 69, ring=4), 64)
    low.play(bass(end, "1w", 28), 64)
    vibes.play(melody("5'w | 7'w | rw", song.key, 4), 64)
    song.slow_down(63, 66, 0.65)
    return song


def substation() -> Song:
    """The dark one, mastered loud."""
    song = fast("Substation", 174, "C minor", loudness=-10, glue=1.6, room_level=0.7)
    drone = chart("Cm | % | Abmaj7 | G7b9")
    hall = chart("Fm9 | % | Cm9 | % | Abmaj7 | % | G7sus4 | G7b9")

    growl = song.add_part("reese", reese_bass, -17, room=0.03)
    riff = "1q re 1e rs 1s 1e 5e 7,e | 1q. b2e 1e re 8s 7s 5e"
    growl.play(bass(drone, riff, 31), 16, 6).play(bass(drone, riff, 31), 52, 4)
    sub = song.add_part("sub", sub_bass, -20, room=0)
    sub.play(bass(drone, "1w", 24), 0, 4).play(bass(hall, "1w", 24), 40)
    stabs = song.add_part("stab", organ, -22, room=0.25, echo=0.3)
    stabs.play(comp(drone, "x....... ........ ........ ..x.....", 55, 74, 3), 8, 8).play(
        comp(drone, "x..x.... ........ ........ ..x.....", 55, 74, 3), 52, 4
    )
    haze = song.add_part("pad", warm_pad, -22, room=0.4)
    haze.play(pads(drone, 53, 73), 0, 4).play(pads(hall, 53, 73), 40).volume((0, -12), (12, 0), (40, 0))
    warning = "1'e re 1'e re 3'q 2'e 1'e | rw | 1'e re 1'e re 5'q 3'e 1'e | 2'h #7h"
    alarm = song.lead("alarm", square_lead, -19.5, room=0.2, echo=0.25)
    alarm.play(melody(warning, song.key, 4), 24, 4).play(melody(warning, song.key, 4), 60, 2)
    slow = "5'w | 4'h 3'h | 2'w | 5h. 1'q | 3'w | 5'h 3'h | 1'h 2'h | #7w"
    song.lead("talk", talking_lead, -19, room=0.35, echo=0.3).play(melody(slow, song.key, 4), 40)

    drums = song.drums("breaks", 1, room=0.08)
    drums.play({"hat": "x.x.x.x. x.x.x.x."}, 8, 8)
    drums.hit("riser", 13.2)
    drums.play(TWO_STEP, 16, 8)
    drums.play(ROLLING | {"kick": "x.x....x ..x....."}, 24, 16)
    drums.play({"kick": "x....... ........", "rim": "........ x......."}, 40, 8)
    drums.play({"snare": "x...x... x...x..."}, 48, 2)
    drums.play({"snare": "x.x.x.x. x.x.x.x."}, 50, 1)
    drums.play({"snare": "xxxxxxxx x......."}, 51, 1)
    drums.play(ROLLING | {"kick": "x.x....x ..x....."}, 52, 16)
    for bar in (16, 24, 32, 52, 60, 68):
        drums.hit("crash", bar, 0.7)
    end = chart("Cm")
    growl.play(bass(end, "1h rh", 31), 68)
    stabs.play(pads(end, 55, 74, 3).staccato(0.2), 68)
    drums.hit("kick", 68)
    return song


def slow_rollers() -> Song:
    """An older sort of jungle: chopped breaks, a dub bass and organ chords left in the echo."""
    song = fast("Slow Rollers", 160, "A minor", swing=0.04, swing_unit=0.25, room="hall", room_level=0.8)
    harmony = chart("Am7 | % | Dm9 | % | Am7 | % | Fmaj7 | Em7")
    dub = song.add_part("organ", organ, -21, room=0.35, echo=0.55)
    skank = "....x... ........ ....x.x. ........"
    dub.play(comp(harmony, skank, 57, 74, 3), 0, 7)
    dub.sweep((0, 900), (8, 3_000), (32, 1_000), (40, 4_000), (56, 4_000))
    low = song.add_part("bass", sub_bass, -17, room=0)
    low.play(bass(harmony, "1q. 1e 3q 5q | 7,q 1h rq", 33), 8, 6)
    chops = {
        "kick": "x.x..... ..x..... x.x..... ..x..x.. x.x..... ..x..... ..x..... x.......",
        "snare": "....x..x .x..x..x ....x..x .x....x. ....x..x .x..x..x ....x..x .x..x.xx",
        "hat": "x.x.x.x. x.x.x.x.",
    }
    drums = song.drums("breaks", 0.5, room=0.18)
    drums.play({"hat": "..x...x. ..x...x."}, 4, 4)
    drums.play(chops, 8, 24)
    drums.play({"rim": "....x... ........ ....x..x ........", "shaker": "x.o.x.o. x.o.x.o."}, 32, 8)
    drums.play(chops | {"ride": "x...x... x...x..."}, 40, 16)
    for bar in (8, 24, 40):
        drums.hit("crash", bar, 0.5)
    first = "1'q. 7e 5q 3q | 5h rh | 4q. 5e 6q 1'q | 7h 5h | 1'q. 2'e 3'q 1'q | 5h rh | 1'q 7q 6q 5q | 7h 5h"
    second = (
        "3'q. 2'e 1'q 7q | 5'h rh | 4'q. 3'e 1'q 6q | 7h 1'h | 3'q. 2'e 1'q 7q | 5h 7h | 1'h 3'h | 2'h 7h"
    )
    horn = song.lead("melodica", soft_lead, -19, room=0.3, echo=0.4)
    horn.play(melody(f"{first} | {second}", song.key, 4), 16).play(
        melody(f"{second} | {first}", song.key, 4), 40
    )
    song.lead("keys", vibraphone, -20, room=0.3, echo=0.3).play(melody(first, song.key, 4), 32)
    end = chart("Am9 | %")
    dub.play(comp(end, "x....... ........", 57, 74), 56)
    low.play(bass(end, "1w", 33), 56)
    drums.hit("kick", 56)
    song.shape((0, 4), (7.9, 4), (8, 0))
    return song
