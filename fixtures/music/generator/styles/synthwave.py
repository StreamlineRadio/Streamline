"""Synthwave: gated snares, octave basses and leads that lean into their notes."""

from instruments import (
    bell_synth,
    bright_pad,
    electric_piano,
    pluck_synth,
    saw_lead,
    soft_lead,
    square_lead,
    synth_bass,
    synth_brass,
    talking_lead,
    warm_pad,
)
from notation import arpeggio, bass, chart, comp, harmonised, melody, pads
from song import Song

OCTAVES = "1e 1e 8e 1e 1e 8e 1e 8e"


def neon(name: str, bpm: float, in_key: str, **settings) -> Song:
    return Song(name, bpm, in_key, balance="club", room="plate", **settings)


def night_drive_to_nowhere() -> Song:
    song = neon("Night Drive to Nowhere", 100, "A minor")
    verse = chart("Am | Fmaj7 | C/E | G")
    chorus = chart("Fmaj7 | G | Am | Em7")

    low = song.add_part("bass", synth_bass, -18, room=0, duck=0.35)
    low.play(bass(verse, OCTAVES, 33), 0, times=3).play(bass(chorus, OCTAVES, 33), 12, times=2)
    low.play(bass(verse, OCTAVES, 33), 20, times=2).play(bass(chorus, OCTAVES, 33), 28, times=2)
    low.sweep((0, 250), (4, 1_800), (40, 1_800))
    haze = song.add_part("pad", bright_pad, -23, room=0.3, duck=0.35)
    for bar, harmony in (
        (4, verse),
        (8, verse),
        (12, chorus),
        (16, chorus),
        (20, verse),
        (24, verse),
        (28, chorus),
        (32, chorus),
    ):
        haze.play(pads(harmony, 53, 73), bar)
    sparks = song.add_part("arpeggio", pluck_synth, -25, room=0.2, echo=0.35, pan=0.25)
    sparks.play(arpeggio(verse, "0 1 2 3 4 3 2 1", 0.25, 57, 76), 20, times=2)
    sparks.play(arpeggio(chorus, "0 1 2 3 4 3 2 1", 0.25, 57, 76), 28, times=2)

    first = "5q. 4e 3q 1q | 1h re 2e 3e 4e | 5q. 4e 3q 5q | 7q. 6e 5h"
    second = "5q. 4e 3q 1q | 1'h re 7e 6e 5e | 5q. 4e 3q 5q | 4e 5e 4e 2e 2h"
    hook = "1'q. 2'e 3'q 1'q | 2'q. 3'e 2'q 7q | 1'h. 5q | 7h 5h"
    rise = "1'q. 2'e 3'q 4'q | 5'q. 4'e 2'q 7q | 3'h. 2'e 1'e | 2'h 7h"
    tune = song.lead("lead", saw_lead, -19, room=0.25, echo=0.25)
    tune.play(melody(f"{first} | {second}", song.key, 4), 4).play(melody(f"{hook} | {rise}", song.key, 4), 12)
    song.lead("soft lead", soft_lead, -19, room=0.3, echo=0.25).play(
        melody(f"{first} | {second}", song.key, 4), 20
    )
    tune.play(melody(f"{hook} | {rise}", song.key, 4), 28)
    above = song.add_part("harmony", saw_lead, -24, room=0.3, pan=-0.3)
    above.play(harmonised(melody(f"{hook} | {rise}", song.key, 4), song.key, -2), 28)

    drums = song.drums("eighties", 0.5, room=0.25)
    beat = {"kick": "x...x... x.x.x...", "snare": "....x... ....x...", "hat": "x.x.x.x. x.x.x.x."}
    drums.play({"kick": "x...x... x...x..."}, 4, 4)
    drums.play(beat, 8, 11)
    drums.play(
        {"high_tom": "x.x..... ........", "mid_tom": "....x.x. ........", "low_tom": "........ x.x.x..."}, 19
    )
    drums.play(beat | {"hat": "xoxoxoxo xoxoxoxo"}, 20, 16)
    for bar in (12, 20, 28):
        drums.hit("crash", bar, 0.7)
    end = chart("Am | %")
    haze.play(pads(end, 53, 73), 36)
    low.play(bass(end, "1w", 33), 36)
    drums.hit("kick", 36)
    drums.hit("crash", 36, 0.8)
    return song


def magnetic_boulevard() -> Song:
    """Three minutes, with the last chorus a whole step up."""
    song = neon("Magnetic Boulevard", 112, "F# minor")
    verse = chart("F#m7 | % | Dmaj7 | E")
    chorus = chart("Dmaj7 | E | C#m7 | F#m7")
    away = chart("Bm7 | % | Dmaj7 | % | F#m7 | % | E6 | %")

    sparks = song.add_part("arpeggio", pluck_synth, -23, room=0.2, echo=0.3, pan=-0.2)
    haze = song.add_part("pad", bright_pad, -22.5, room=0.3, duck=0.3)
    low = song.add_part("bass", synth_bass, -18, room=0, duck=0.35)
    galloping = "1e 1s 1s 1e 1s 1s 1e 1s 1s 8e 7e"

    def verse_at(bar, times):
        sparks.play(arpeggio(verse, "0 2 1 3 2 4 1 3", 0.25, 57, 76), bar, times)
        low.play(bass(verse, galloping, 30), bar, times)

    def chorus_at(bar, times, up=0):
        haze.play(pads(chorus, 54, 74), bar, times, transpose=up)
        low.play(bass(chorus, OCTAVES, 30), bar, times, transpose=up)

    sparks.play(arpeggio(verse, "0 2 1 3 2 4 1 3", 0.25, 57, 76), 0, 2)
    verse_at(8, 4)
    chorus_at(24, 4)
    verse_at(40, 2)
    chorus_at(48, 2)
    haze.play(pads(away, 54, 74), 56)
    low.play(bass(away, "1w", 30), 56)
    chorus_at(64, 4, up=2)
    sparks.sweep((0, 400), (8, 3_500), (24, 5_000), (48, 5_000))

    ask = "re 1e 3e 5e 7q. 5e | 4q 3e 5e rh | re 1e 3e 5e 1'q. 7e | 7h 2'q 7q"
    reply = "re 1e 3e 5e 7q. 5e | 4q 5e 7e rh | re 6e 1'e 3'e 5'q. 3'e | 2'h 7h"
    hook = "3'q. 2'e 1'q 3'q | 2'q. 7e 2'h | 2'q. 1'e 7q 5q | 1'h. rq"
    rise = "3'q. 2'e 1'q 3'q | 4'q. 3'e 2'q 7q | 5'q. 4'e 2'q 7q | 1'h. rq"
    tune = song.lead("lead", square_lead, -19, room=0.2, echo=0.25)
    tune.play(melody(f"{ask} | {reply}", song.key, 4), 16).play(
        melody(f"{hook} | {rise}", song.key, 4), 24, 2
    )
    tune.play(melody(f"{ask} | {reply}", song.key, 4), 40).play(melody(f"{hook} | {rise}", song.key, 4), 48)
    tune.play(melody(f"{hook} | {rise}", song.key, 4), 64, 2, transpose=2)
    answer = "rh 1'h | 4'q. 3'e 1'h | rh 3'h | 1'h. 5q | rh 5h | 1'q. 3'e 5'h | 2'w | 7w"
    song.lead("talk", talking_lead, -20, room=0.3, echo=0.3).play(melody(answer, song.key, 4), 56)
    stack = song.add_part("brass", synth_brass, -23, room=0.25)
    stack.play(comp(chorus, "x-----.. x-..x-..", 57, 76), 32, 2).play(
        comp(chorus, "x-----.. x-..x-..", 57, 76), 64, 4, transpose=2
    )

    drums = song.drums("eighties", 0.5, room=0.22)
    beat = {"kick": "x.....x. x.....x.", "snare": "....x... ....x...", "hat": "xoxoxoxo xoxoxoxo"}
    fill = {"kick": "x.....x. x.......", "snare": "....x... ....x.xx", "low_tom": "........ ..x..x.."}
    drums.play({"hat": "x...x... x...x..."}, 4, 4)
    drums.play(beat, 8, 15)
    drums.play(fill, 23)
    drums.play(beat | {"open_hat": "..x...x. ..x...x."}, 24, 15)
    drums.play(fill, 39)
    drums.play(beat, 40, 16)
    drums.play({"kick": "x....... ........", "clap": "........ x......."}, 56, 7)
    drums.play({"snare": "x.x.x.x. xxxxxxxx"}, 63)
    drums.play(beat | {"open_hat": "..x...x. ..x...x.", "tambourine": "x.xxx.xx x.xxx.xx"}, 64, 16)
    for bar in (8, 24, 40, 48, 56, 64, 72, 80):
        drums.hit("crash", bar, 0.7)
    end = chart("E6 | F#add9 | %")
    haze.play(pads(end, 54, 74), 80, transpose=2)
    low.play(bass(end, "1w", 30), 80, transpose=2)
    sparks.play(arpeggio(end, "0 1 2 3 4 5 6 7", 0.25, 54, 74), 80, transpose=2)
    song.slow_down(81, 83, 0.8)
    song.shape((0, 5), (7.9, 5), (8, 0))
    return song


def polaroid_summer() -> Song:
    song = neon("Polaroid Summer", 92, "D major", swing=0.04, swing_unit=0.25)
    verse = chart("Dadd9 | A/C# | Bm7 | Gmaj7")
    chorus = chart("Gmaj7 | A | Bm7 | F#m7")

    keys = song.add_part("keys", electric_piano, -22, room=0.2, pan=-0.2)
    keys.play(comp(verse, "x---..x- ..x-x---", 54, 73), 0, 3).play(
        comp(verse, "x---..x- ..x-x---", 54, 73), 20, 2
    )
    haze = song.add_part("brass", synth_brass, -21.5, room=0.3, duck=0.25)
    haze.play(pads(chorus, 54, 74), 12, 2).play(pads(chorus, 54, 74), 28, 2)
    low = song.add_part("bass", synth_bass, -18, room=0, duck=0.3)
    line = "1q. 1e re 1e 5e 7e"
    for bar, harmony in (
        (4, verse),
        (8, verse),
        (12, chorus),
        (16, chorus),
        (20, verse),
        (24, verse),
        (28, chorus),
        (32, chorus),
    ):
        low.play(bass(harmony, line, 31), bar)

    bells = song.lead("bells", bell_synth, -20, room=0.3, echo=0.3)
    first = "5e 1'e 3'q 2'e 1'e 2'q | 1'e 7e 5q 2'h | 6e 1'e 3'q 5'e 3'e 2'q | 1'q 6q 5h"
    second = "5e 1'e 3'q 2'e 1'e 2'q | 3'e 2'e 5q 7h | 6e 1'e 3'q 5'e 6'e 5'q | 3'q 2'q 1'h"
    bells.play(melody(f"{first} | {second}", song.key, 4), 4).play(
        melody(f"{first} | {second}", song.key, 4), 20
    )
    hook = "3'h 2'e 1'e 6q | 2'h. 5q | 3'q. 2'e 1'q 6q | 5w | 3'h 5'e 3'e 1'q | 2'h 1'q 7q | 1'q. 6e 1'q 3'q | 2'h 5h"
    tune = song.lead("lead", saw_lead, -19, room=0.25, echo=0.25)
    tune.play(melody(hook, song.key, 4), 12).play(melody(hook, song.key, 4), 28)

    drums = song.drums("eighties", 0, room=0.2)
    beat = {"kick": "x......x ..x.....", "snare": "....x... ....x...", "hat": "x.x.x.x. x.x.x.xo"}
    drums.play({"clap": "....x... ....x..."}, 2, 2)
    drums.play(beat, 4, 8)
    drums.play(beat | {"kick": "x..x...x ..x.....", "tambourine": "..x...x. ..x...x."}, 12, 8)
    drums.play(beat, 20, 8)
    drums.play(beat | {"kick": "x..x...x ..x.....", "tambourine": "..x...x. ..x...x."}, 28, 8)
    for bar in (12, 28):
        drums.hit("crash", bar, 0.7)
    end = chart("Gmaj7 | Dadd9")
    haze.play(pads(end, 54, 74), 36)
    low.play(bass(end, "1w", 31), 36)
    bells.play(melody("3'q 1'q 6q 5q | 1'w", song.key, 4), 36)
    drums.hit("kick", 36)
    song.slow_down(36, 37, 0.75)
    return song


def arcade_closing_time() -> Song:
    song = neon("Arcade Closing Time", 78, "E minor", echo_beats=0.5)
    verse = chart("Em9 | Cmaj7 | Am9 | B7sus4 B7")
    chorus = chart("Cmaj7 | D | Gmaj7 | Em7 | Am7 | B7 | Em9 | %")

    haze = song.add_part("pad", warm_pad, -20.5, room=0.4)
    haze.play(pads(verse, 52, 72), 0, 3).play(pads(chorus, 52, 72), 12).play(pads(verse, 52, 72), 20, 1).play(
        pads(chorus, 52, 72), 24
    )
    drops = song.add_part("arpeggio", pluck_synth, -24, room=0.3, echo=0.4, pan=0.2)
    drops.play(arpeggio(verse, "4 2 1 0 3 2 1 0", 0.5, 59, 77), 0, 3).play(
        arpeggio(chorus, "4 2 1 0 3 2 1 0", 0.5, 59, 77), 24
    )
    low = song.add_part("bass", synth_bass, -19, room=0)
    low.play(bass(verse, "1h. 5e 7e", 28), 4, 2).play(bass(chorus, "1q. 1e 1h", 28), 12)
    low.play(bass(verse, "1h. 5e 7e", 28), 20).play(bass(chorus, "1q. 1e 1h", 28), 24)

    first = "5h. 3e 4e | 5q 3q 1h | 1'h 7e 6e 5q | 1'h #7h"
    second = "5h. 7e 1'e | 3'q 2'q 1'h | 1'q. 7e 6q 5q | 4h 2h"
    big = "3'h 2'q 1'q | 2'h. 7q | 2'q 3'q 5'h | 3'h 2'h | 1'q 3'q 5'q 3'q | 2'h #7h | 1'w | rw"
    tune = song.lead("lead", soft_lead, -18.5, room=0.35, echo=0.3)
    tune.play(melody(f"{first} | {second}", song.key, 4), 4).play(melody(first, song.key, 4), 20)
    wide = song.lead("big lead", saw_lead, -19, room=0.35, echo=0.3)
    wide.play(melody(big, song.key, 4), 12).play(melody(big, song.key, 4), 24)

    drums = song.drums("eighties", 0, room=0.35)
    beat = {"kick": "x....... ..x.....", "snare": "....x... ....x...", "hat": "x...x... x...x..."}
    drums.play(beat, 4, 7)
    drums.play(
        {
            "kick": "x....... ........",
            "high_tom": "....x... ........",
            "mid_tom": "........ x......",
            "low_tom": "........ ....x.x.",
        },
        11,
    )
    drums.play(beat | {"hat": "x.x.x.x. x.x.x.x."}, 12, 20)
    for bar in (12, 24):
        drums.hit("crash", bar, 0.7)
    song.fade_out(28, 32)
    return song


def turbo_kustweg() -> Song:
    """Mastered loud on purpose, for the loudness levelling."""
    song = neon("Turbo Kustweg", 128, "C minor", loudness=-9.5, glue=1.6)
    riff_chords = chart("Cm | Ab | Bb | Gm")
    chorus = chart("Ab | Bb | Cm | Gm7 | Ab | Bb | Eb | G7")
    drive = "1s 1s 8s 1s 1s 8s 1s 1s 1s 1s 8s 1s 1s 8s 1s 8s"

    low = song.add_part("bass", synth_bass, -17, room=0, duck=0.45)
    low.play(bass(riff_chords, drive, 31), 0, 4).play(bass(chorus, drive, 31), 16)
    low.play(bass(riff_chords, drive, 31), 24, 2).play(bass(chorus, drive, 31), 36)
    low.sweep((0, 300), (4, 2_500), (48, 2_500))
    haze = song.add_part("pad", bright_pad, -22, room=0.2, duck=0.5)
    haze.play(pads(riff_chords, 55, 75, 3), 4, 3).play(pads(chorus, 55, 75), 16)
    haze.play(pads(riff_chords, 55, 75, 3), 24, 3).play(pads(chorus, 55, 75), 36)

    riff = "1'e 1'e re 5e 7e 1'e re 3'e | 1'e re 6e re 3'q 1'q | 2'e 2'e re 7e 4'e 2'e re 7e | 5e re 7e 2'e 5'q 2'q"
    anthem = (
        "3'h 5'h | 6'q. 5'e 4'h | 5'h 3'h | 2'q 4'q 5'h | 3'h 5'h | 4'q. 5'e 6'q 4'q | 5'h. 3'q | 4'h 2'h"
    )
    sharp = song.lead("riff", square_lead, -19, room=0.12, echo=0.18)
    sharp.play(melody(riff, song.key, 4), 8, 2).play(melody(riff, song.key, 4), 24, 2)
    tune = song.lead("lead", saw_lead, -18, room=0.2, echo=0.22)
    tune.play(melody(anthem, song.key, 4), 16).play(melody(anthem, song.key, 4), 36)
    below = song.add_part("harmony", saw_lead, -22, room=0.2, pan=0.3)
    below.play(harmonised(melody(anthem, song.key, 4), song.key, -2), 36)

    drums = song.drums("eighties", 1, room=0.12)
    beat = {"kick": "x...x... x...x...", "snare": "....x... ....x...", "hat": "x.xxx.xx x.xxx.xx"}
    drums.play({"kick": "x...x... x...x..."}, 4, 4)
    drums.play(beat, 8, 24)
    drums.play({"snare": "x...x... x.x.x.x.", "kick": "x....... ........"}, 34, 1)
    drums.play({"snare": "x.x.x.x. xxxxxxxx"}, 35, 1)
    drums.play(beat | {"open_hat": "..x...x. ..x...x."}, 36, 8)
    for bar in (8, 16, 24, 36, 44):
        drums.hit("crash", bar, 0.8)
    end = chart("Cm")
    haze.play(pads(end, 55, 75, 3).staccato(0.12), 44)
    low.play(bass(end, "1e rh.e", 31), 44)
    sharp.play(melody("1'e rh.e", song.key, 4), 44)
    drums.hit("kick", 44)
    return song
