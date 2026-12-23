"""Funk, soul and disco: everything happens around the sixteenths, and the holes matter."""

from functools import partial

from effects import chorus
from instruments import (
    brass,
    electric_bass,
    electric_piano,
    guitar,
    house_piano,
    muted_guitar,
    organ,
    slap_bass,
    strings,
    talking_lead,
    trumpet,
    vibraphone,
)
from notation import bass, chart, comp, harmonised, melody, pads
from song import Song


def tight(name: str, bpm: float, in_key: str, **settings) -> Song:
    settings = {"room": "studio", "swing": 0.06, "swing_unit": 0.25} | settings
    return Song(name, bpm, in_key, balance="natural", **settings)


def butter_side_up() -> Song:
    song = tight("Butter Side Up", 104, "E dorian")
    vamp = chart("E9 | % | E9 | A13")
    bridge = chart("Gmaj7 | A13 | Bm7 | B7#9")

    low = song.add_part("bass", slap_bass, -18, room=0.02)
    groove = (
        "1e rs 1s re 8s 7s rs 5s 7e rs 5s 7s 8s | 1e rs 1s re 5e 7e 8e re 7s 5s | "
        "1e rs 1s re 8s 7s rs 5s 7e rs 5s 7s 8s | 1e. 1s re 5e 6q 5e 3e"
    )
    low.play(bass(vamp, groove), 0, 5).play(bass(bridge, "1e. 1s re 1e 5e 8e re ae"), 20, 2).play(
        bass(vamp, groove), 28, 3
    )
    scratch = song.add_part("guitar", muted_guitar, -24, room=0.08, pan=0.4)
    scratch.play(comp(vamp, "..xo..x. xo..x.xo", 59, 76, 3), 4, 4).play(
        comp(bridge, "x.xox.xo x.xox.xo", 59, 76, 3), 20, 2
    )
    scratch.play(comp(vamp, "..xo..x. xo..x.xo", 59, 76, 3), 28, 3)
    wash = song.add_part("organ", organ, -25, room=0.15, pan=-0.3)
    wash.play(comp(vamp, "........ x-----..", 55, 74), 8, 3).play(pads(bridge, 55, 74), 20, 2).play(
        pads(vamp, 55, 74), 32, 2
    )

    riff = "re 5s 7s 1'e rs 7s re 5e 7q | rw | re 5s 7s 1'e rs b3's re 1'e 7q | 6q 6e 5e 4h"
    section = song.lead("brass", brass, -19, room=0.15)
    section.play(melody(riff, song.key, 4), 8, 3).play(melody(riff, song.key, 4), 32, 2)
    section.play(harmonised(melody(riff, song.key, 4), song.key, 2), 16).play(
        harmonised(melody(riff, song.key, 4), song.key, 2), 36
    )
    solo = (
        "3'q. 2'e 7e 5e 3q | 1'e re 6e 1'e 3'e 2'e 1'q | 5'q 4'e 2'e 1'e 7e 5q | 7e 5e 4e 2e #7,q 5q | "
        "7e 2'e 3'e 5'e re 3'e 2'q | 1'e 3'e 5'e 1''e 6'q 5'q | 2''e 1''e 7'e 5'e 4'e 2'e 1'q | 7'e 5'e 3'e 2'e 5'h"
    )
    song.lead("talk", talking_lead, -19, room=0.15, echo=0.12).play(melody(solo, song.key, 4), 20)

    drums = song.drums("studio", 0.5, room=0.12)
    beat = {
        "kick": "x..x..x. ..x.....",
        "snare": "....x..o .o..x..o",
        "hat": "x.xxx.x. x.xxx.x.",
        "open_hat": "........ .......x",
    }
    drums.play({"kick": "x....... ..x.....", "snare": "....x... ....x..."}, 0, 4)
    drums.play(beat, 4, 15)
    drums.play(beat | {"snare": "....x..o x.x.x.xx"}, 19)
    drums.play(beat | {"cowbell": "x...x... x...x...", "tambourine": "..x...x. ..x...x."}, 20, 8)
    drums.play(beat, 28, 12)
    for bar in (4, 20, 28):
        drums.hit("crash", bar, 0.6)
    end = chart("E9")
    low.play(bass(end, "1e rh.e"), 40)
    section.play(pads(end, 55, 74).staccato(0.12), 40)
    drums.play({"kick": "x...............", "snare": "x..............."}, 40)
    return song


def laundromat_strut() -> Song:
    song = tight("Laundromat Strut", 90, "G mixolydian", swing=0.17)
    vamp = chart("G7 | % | C9 | G7 F9")
    lift = chart("Ebmaj7 | F13 | G7 | %")

    low = song.add_part("bass", electric_bass, -18, room=0.02)
    lope = "1q rs 1s 3s 4s 5e 7e re 5s 1s | 1q rs 7,s 1e re 5e 7s 5s 3e"
    low.play(bass(vamp, lope, 31), 0, 4).play(bass(lift, "1e. 5s 8e re 1e. 5s 8e 7e", 31), 16, 2).play(
        bass(vamp, lope, 31), 24, 3
    )
    keys = song.add_part(
        "keys", electric_piano, -22.5, room=0.15, pan=-0.25, effect=partial(chorus, mix=0.35)
    )
    keys.play(comp(vamp, "..x-..x. ....x-..", 53, 72), 4, 3).play(pads(lift, 53, 72), 16, 2).play(
        comp(vamp, "..x-..x. ....x-..", 53, 72), 24, 3
    )
    scratch = song.add_part("guitar", muted_guitar, -26, room=0.06, pan=0.45)
    scratch.play(comp(vamp, "....x..o ....x.o.", 60, 76, 3), 8, 2).play(
        comp(vamp, "....x..o ....x.o.", 60, 76, 3), 24, 3
    )

    question = "5s 7s 1'e rs 7s 5e re b3e 4e 5e | 1'q rq b3'e 2'e 1'e 7e | 5q b3's 2's 1'e 6e 5e b3q | 4e 5e 3e 2e 1q rq"
    answer = "5s 7s 1'e rs 7s 1'e re b3'e 2'e 1'e | 3'q rq b3'e 2'e 1'e 7e | 1'e 2'e b3'q 5'q b3'e 1'e | 2'e 1'e 7e 5e 7q rq"
    talk = song.lead("talk", talking_lead, -18.5, room=0.12, echo=0.15)
    talk.play(melody(f"{question} | {answer}", song.key, 4), 8)
    horn = song.lead("trumpet", trumpet, -18.5, room=0.2, echo=0.1)
    horn.play(melody("5'h 4'e 3'e 1'q | 2'h. 1'e 2'e | 3'h 1'q 5q | 7q 1'e 2'e 5'h", song.key, 4), 16, 2)
    talk.play(melody(f"{question} | {answer}", song.key, 4), 24)
    horn.play(melody("1'w | b7q 6q 5h | rw | 2'q 1'q 7h", song.key, 4), 32)

    drums = song.drums("studio", 0.5, room=0.15)
    beat = {"kick": "x......x ..x..o..", "snare": "..o.x..o .o..x.o.", "hat": "x.xxx.xx x.xxx.xx"}
    drums.play({"snap": "....x... ....x...", "hat": "x...x... x...x..."}, 0, 4)
    drums.play(beat, 4, 11)
    drums.play(beat | {"snare": "..o.x..o .o..xxxx"}, 15)
    drums.play(beat | {"tambourine": "....x... ....x...", "conga": "..x..x.x ..x..x.x"}, 16, 20)
    drums.hit("crash", 16, 0.6)
    drums.hit("crash", 24, 0.6)
    end = chart("G7 | %")
    low.play(bass(end, "1h 1h", 31), 36)
    keys.play(pads(end, 53, 72), 36)
    drums.hit("kick", 36)
    song.slow_down(35, 36, 0.8)
    return song


def mirrorball_maintenance() -> Song:
    song = tight("Mirrorball Maintenance", 118, "C minor", swing=0.0, room="plate")
    cycle = chart("Cm9 | Fm9 | Bb13 | Ebmaj9 | Abmaj9 | Dm7b5 | G7b9 | Cm9")

    low = song.add_part("bass", electric_bass, -18, room=0.02)
    bounce = "1e 8e 1e 8e 1e 8e 5e 8e"
    low.play(bass(cycle, bounce, 31), 8, 2).play(bass(cycle, "1q re 1s 1s 5e 8e 7e 5e", 31), 24).play(
        bass(cycle, bounce, 31), 32, 2
    )
    chop = song.add_part("guitar", muted_guitar, -23, room=0.1, pan=0.35)
    chop.play(comp(cycle, "x.xx..xx x.xx..x.", 58, 75, 3), 0, 6)
    keys = song.add_part("piano", house_piano, -23, room=0.12, pan=-0.25)
    keys.play(comp(cycle, "x--x--x- --x--x--", 53, 73), 16).play(
        comp(cycle, "x--x--x- --x--x--", 53, 73), 32, 2
    )
    theme = "5'h 3'q 2'q | 1'h. 3'q | 2'h 7q 1'q | 5h. 7q | 1'h 3'q 1'q | 6q 1'q 2'q 4'q | #7h. 2'q | 1'h rh"
    high = song.lead("strings", strings, -18.5, room=0.3)
    line = melody(theme, song.key, 4)
    high.play(line, 8).play(line, 32).play(line, 40)
    song.add_part("strings above", strings, -22, room=0.3).play(line.transposed(12), 16).play(
        line.transposed(12), 40
    )
    stab = "x..x.... ........ ..x...x. ........"
    song.add_part("brass", brass, -22, room=0.2).play(comp(cycle, stab, 58, 77), 16).play(
        comp(cycle, stab, 58, 77), 40
    )
    answer = "3'e 2'e 1'e 5e rh | re 4e 6e 1'e 3'q 1'q | 2'e 7e 4e 2e rh | re 3e 5e 7e 2'q 3'q | 5'q 3'e 1'e 5h | 4'q 2'e 1'e 6h | 2'e 4'e 6'e 4'e 2'q #7q | 1'q rh."
    song.lead("vibes", vibraphone, -19, room=0.2, echo=0.2).play(melody(answer, song.key, 4), 24)

    drums = song.drums("studio", 0.5, room=0.1)
    beat = {
        "kick": "x...x... x...x...",
        "snare": "....x... ....x...",
        "open_hat": "..x...x. ..x...x.",
        "hat": "x..xx..x x..xx..x",
    }
    drums.play({"kick": "x...x... x...x...", "hat": "x..xx..x x..xx..x"}, 4, 4)
    drums.play(beat, 8, 16)
    drums.play(beat | {"conga": "..xx.... ..x.x.x.", "low_conga": "......x. x......."}, 24, 8)
    drums.play(beat | {"tambourine": "x.xxx.xx x.xxx.xx"}, 32, 16)
    for bar in (7, 23, 31, 39):
        drums.play({"high_tom": "........ x.x.....", "low_tom": "........ ....x.xx"}, bar)
    for bar in (8, 24, 32, 40, 48):
        drums.hit("crash", bar, 0.65)
    end = chart("Cm9 | %")
    low.play(bass(end, "1w", 31), 48)
    keys.play(pads(end, 53, 73), 48)
    high.play(pads(end, 60, 77), 48)
    drums.hit("kick", 48)
    song.shape((0, 6), (3.9, 6), (4, 1), (7.9, 1), (8, 0))
    return song


def sunday_shoes() -> Song:
    """Soul in twelve-eight: the beat is split in three."""
    song = tight("Sunday Shoes", 66, "Ab major", swing=0.0, room="plate", room_level=0.8)
    verse = chart("Abmaj7 | C7#5 | Fm9 | Ab9 | Dbmaj7 | Dbm6 | Abmaj7/Eb Fm7 | Bbm7 Eb13")
    plea = chart("Dbmaj7 | Cm7 | Bbm7 | Abmaj7 | Dbmaj7 | C7b9 | Bbm9 | Eb9sus4 Eb9")

    wash = song.add_part("organ", organ, -22, room=0.2, pan=-0.2)
    wash.play(pads(verse, 53, 72), 0, 2).play(pads(plea, 53, 72), 16)
    keys = song.add_part("piano", house_piano, -22, room=0.2, pan=0.2)
    trips = "xoo xoo xoo xoo"
    keys.play(comp(verse, trips, 55, 74, 3, steps_per_beat=3), 0, 2).play(
        comp(plea, trips, 55, 74, 3, steps_per_beat=3), 16
    )
    low = song.add_part("bass", electric_bass, -18, room=0.02)
    low.play(bass(verse, "1q 1tt 5t 8q 5tt at", 32), 0, 2).play(bass(plea, "1q. 5e 8q 5q", 32), 16)

    first = (
        "5q 3't 2't 1't 5h | 3'h 2'q 1'q | 1't 2't 3't 5'h 3'q | b7h 5h | 6q 1't 3't 4't 3'h | "
        "1'q 2'q b6h | 5q 1'q 3'h | 2'q 4'q 2'q 7q"
    )
    second = "4'h 3't 1't 6t 1'q | 5'h. 3'q | 4't 3't 2't 6h 1'q | 3'h 5h | 6'q. 5'e 4'q 3'q | 3'q 5'q b2'q 7q | 1'q 3'q 2'h | 1'h 7h"
    horn = song.lead("trumpet", trumpet, -18, room=0.3, echo=0.08)
    horn.play(melody(first, song.key, 4), 8)
    song.lead("keys", electric_piano, -18.5, room=0.25).play(melody(first, song.key, 4), 0)
    horn.play(melody(second, song.key, 4), 16)
    section = song.add_part("brass", brass, -23, room=0.25)
    section.play(comp(verse, "........x--- ........x-x-", 56, 75, 3, steps_per_beat=3), 8).play(
        pads(plea, 56, 75, 3), 16
    )
    section.volume((8, 0), (16, -6), (23, 0))

    drums = song.drums("studio", 0, room=0.2)
    beat = {"kick": "x.. ... x.x ...", "snare": "... x.. ... x..", "hat": "xoo xoo xoo xoo"}
    drums.play({"rim": beat["snare"], "hat": beat["hat"], "kick": beat["kick"]}, 0, 7, steps_per_beat=3)
    drums.play(beat | {"snare": "... x.. ... xxx"}, 7, 1, steps_per_beat=3)
    drums.play(beat, 8, 16, steps_per_beat=3)
    for bar in (8, 16):
        drums.hit("crash", bar, 0.5)
    end = chart("Dbmaj7 | Abmaj7 | %")
    wash.play(pads(end, 53, 72), 24)
    low.play(bass(end, "1w", 32), 24)
    keys.play(pads(end, 55, 74), 24)
    horn.play(melody("4'h 3'h | 5'w | rw", song.key, 4), 24)
    drums.hit("kick", 25, 0.7)
    song.slow_down(23, 25, 0.75)
    return song


def elevator_pitch() -> Song:
    """A jingle: twelve bars and a hit."""
    song = tight("Elevator Pitch", 116, "Bb major")
    form = chart(
        "Bb6 | Gm7 | Cm7 | F13 | Bb6 Bb7 | Eb6 Edim7 | Bb6/F G7b9 | C9 F13 | Bb6 | Gm7 | Cm7 F13 | Bb6"
    )
    low = song.add_part("bass", slap_bass, -18, room=0.02)
    low.play(bass(form, "1e. 1s re 8e 5e. 5s 7e ae"), 0)
    keys = song.add_part("piano", house_piano, -21.5, room=0.12, pan=-0.25)
    keys.play(comp(form, "x..x..x. ..x.x...", 53, 72), 0)
    scratch = song.add_part("guitar", guitar, -24, room=0.1, pan=0.35)
    scratch.play(comp(form, "....x... ....x..o", 58, 75, 3).staccato(0.35), 0)
    tune = (
        "5e 6e 1'e 3'e 2'e 1'e 6q | 5e 6e 1'e 3'e 5'h | 4'e 3'e 2'e 6e 1'q 2'q | 3'e 2'e 7e 5e 6q rq | "
        "5e 6e 1'e 3'e b7'q 5'q | 6'e 5'e 4'e 1'e #4'q 1'q | 5'q 3'q #1'q 3'q | 2'e 3'e #4'e 6'e 5'q 4'q | "
        "5e 6e 1'e 3'e 2'e 1'e 6q | 5e 6e 1'e 3'e 5'h | 6'e 4'e 2'e 1'e 7e 2'e 4'e 6'e | 5'e 3'e 1'q rh"
    )
    section = song.lead("brass", brass, -18, room=0.18)
    section.play(melody(tune, song.key, 4), 0)
    drums = song.drums("studio", 0.5, room=0.12)
    drums.play(
        {
            "kick": "x..x..x. ..x.....",
            "snare": "....x... ....x..o",
            "hat": "x.x.x.x. x.x.x.x.",
            "tambourine": "..x...x. ..x...x.",
        },
        0,
        11,
    )
    drums.play({"kick": "x..x..x. ........", "snare": "....x... x.xx...."}, 11)
    drums.hit("crash", 0, 0.6)
    drums.hit("crash", 11, 0.6)
    end = chart("Bb69")
    keys.play(pads(end, 53, 74).staccato(0.4), 12)
    low.play(bass(end, "1q rh."), 12)
    section.play(pads(end, 58, 77).staccato(0.3), 12)
    drums.hit("kick", 12)
    drums.hit("crash", 12, 0.7)
    return song
