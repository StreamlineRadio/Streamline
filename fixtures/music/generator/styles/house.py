"""House: a kick on every beat, everything else making room for it."""

from instruments import (
    electric_piano,
    guitar,
    house_piano,
    marimba,
    muted_guitar,
    organ,
    pluck_synth,
    round_bass,
    slap_bass,
    soft_lead,
    soft_stab,
    strings,
    sub_bass,
    supersaw,
    talking_lead,
    vibraphone,
    warm_pad,
)
from notation import arpeggio, bass, chart, comp, harmonised, melody, pads
from song import Song

FLOOR = "x...x... x...x..."
OFFBEAT = "..x...x. ..x...x."


def okkernoot() -> Song:
    """A long one for beat matching: sixteen bars of drums at the front, sixteen at the back."""
    song = Song("Okkernoot", 121, "A dorian", balance="club", room="plate", swing=0.05, swing_unit=0.25)
    verse = chart("Am9 | % | D9 | Em7")
    drift = chart("Fmaj9 | % | Em7 | Am9")

    drums = song.drums("house")
    drums.play({"kick": FLOOR}, 0, 40)
    drums.play({"kick": FLOOR}, 48, 48)
    drums.play({"hat": OFFBEAT}, 4, 36)
    drums.play({"hat": OFFBEAT}, 48, 40)
    drums.play({"shaker": "xoxoxoxo xoxoxoxo"}, 8, 72)
    drums.play({"clap": "....x... ....x..."}, 12, 28)
    drums.play({"clap": "....x... ....x..."}, 48, 36)
    congas = {"conga": "...x..x. ....x.x.", "low_conga": "x....... ..x....."}
    drums.play(congas, 8, 16)
    drums.play(congas, 56, 32)
    drums.play({"open_hat": OFFBEAT}, 56, 16)
    drums.hit("riser", 46.2)
    drums.hit("crash", 48, 0.7)

    low = song.add_part("bass", round_bass, -18, room=0, duck=0.5)
    groove = "re 1e rq 1e 1e re 7,e | re 1e re 5,e rq 1e 2e"
    low.play(bass(verse, groove, 33), 16, times=6).play(bass(verse, groove, 33), 48, times=8)
    stab = song.add_part("stab", soft_stab, -21, room=0.25, echo=0.25, duck=0.35)
    stab.play(comp(verse, "..x...x. ..x..x..", 55, 74), 24, times=4)
    stab.play(comp(verse, "..x...x. ..x..x..", 55, 74), 48, times=8)
    stab.sweep((24, 500), (39, 3_500), (48, 1_200), (56, 5_000), (76, 5_000), (80, 700))
    haze = song.add_part("pad", warm_pad, -24, room=0.4, duck=0.45)
    haze.play(pads(drift, 52, 72), 40, times=2).play(pads(verse, 52, 72), 56, times=4)

    hook = "re 5e 7e 1'e re 7e 5q | 4e 5e re 3e rh | re 4e 6e 1'e re 6e 4q | 5e 4e re 2e rh"
    turn = "re 5e 7e 1'e re 3'e 2'q | 1'e 7e re 5e rh | re 4e 6e 1'e re 2'e 1'q | 7e 5e re 4e 5h"
    tune = song.lead("vibes", vibraphone, -20, room=0.25, echo=0.3)
    tune.play(melody("1'h. 7e 5e | 3h. 5q | 7h. 5e 4e | 5w", song.key), 40, times=2)
    tune.play(melody(f"{hook} | {turn}", song.key), 56, times=2)
    return song


def sunday_stairs() -> Song:
    song = Song("Sunday Stairs", 124, "F major", balance="club", room="plate")
    verse = chart("Dm9 | Bbmaj9 | Fmaj9/A | C13sus4 C7")
    riff = "x..x..x. ..x..x.."

    keys = song.add_part("piano", house_piano, -19, room=0.15, duck=0.2)
    keys.play(comp(verse, riff, 53, 74, 5), 0, times=2).play(comp(verse, riff, 53, 74, 5), 8, times=4)
    keys.play(pads(verse, 53, 74, 5), 24, times=2).play(comp(verse, riff, 53, 74, 5), 32, times=6)
    keys.play(pads(chart("Fmaj9"), 53, 74, 5), 56)
    low = song.add_part("organ bass", organ, -19, room=0, duck=0.4)
    line = "re 1e re 1e re 8e 5e 1e"
    low.play(bass(verse, line, 36), 8, times=4).play(bass(verse, line, 36), 32, times=6)
    low.play(bass(chart("Fmaj9"), "1h rh", 36), 56)

    hook = "1'e 3'e re 3'e 2'e 1'e 6q | 1'e 3'e re 5'e 3'h | 5'e 3'e re 2'e 1'e 2'e 3'q | 2'h. 5q"
    reply = "1'e 3'e re 3'e 2'e 1'e 6q | 1'e 3'e re 5'e 6'h | 5'e 3'e re 2'e 3'e 2'e 1'q | 1'h 2'h"
    tune = song.lead("lead", soft_lead, -18.5, room=0.25, echo=0.25)
    tune.play(melody(f"{hook} | {reply}", song.key, 4), 16).play(
        melody(f"{hook} | {reply}", song.key, 4), 40, times=2
    )
    high = song.add_part("strings", strings, -24, room=0.35, duck=0.3)
    high.play(pads(verse, 65, 82, 3), 24, times=2).play(pads(verse, 65, 82, 3), 40, times=4)
    high.volume((24, -8), (31, 0))

    drums = song.drums("house", 0.5)
    full = {"kick": FLOOR, "clap": "....x... ....x...", "open_hat": OFFBEAT, "hat": "o.oxo.ox o.oxo.ox"}
    drums.play({"kick": FLOOR}, 4, 4)
    drums.play(full, 8, 16)
    drums.play({"snap": "....x... ....x..."}, 24, 4)
    drums.play({"clap": "x...x... x...x..."}, 28, 2)
    drums.play({"clap": "x.x.x.x. x.x.x.x."}, 30, 1)
    drums.hit("riser", 30.2)
    drums.play(full | {"tambourine": "..x...x. ..x...x."}, 32, 24)
    for bar in (8, 32, 48, 56):
        drums.hit("crash", bar, 0.75)
    drums.hit("kick", 56)
    return song


def velvet_elevator() -> Song:
    """A disco loop behind a filter that opens floor by floor."""
    song = Song("Velvet Elevator", 122, "G major", balance="club", room="plate", swing=0.04, swing_unit=0.25)
    loop = chart("Cmaj9 | Bm7 | Am9 | D13")
    opening = (
        (0, 260),
        (15, 2_400),
        (16, 7_000),
        (31.8, 7_000),
        (32, 500),
        (39.8, 4_000),
        (40, 9_000),
        (56, 9_000),
    )

    scratch = song.add_part("guitar", muted_guitar, -23, pan=0.3, room=0.1)
    scratch.play(comp(loop, "x.xx.xx. x.xx.xxo", 57, 74, 3), 0, times=14).sweep(*opening)
    keys = song.add_part("keys", electric_piano, -23, pan=-0.25, room=0.15, duck=0.35)
    keys.play(comp(loop, "x--..x-. ..x--...", 52, 71), 0, times=14).sweep(*opening)
    violins = song.add_part("strings", strings, -21, room=0.25, duck=0.35)
    theme = melody("3'h. 2'e 1'e | 2'h. 7q | 1'h. 6e 1'e | 7h 2'h", song.key, 4)
    for bar in (*range(8, 32, 4), *range(40, 56, 4)):
        violins.play(theme, bar).play(harmonised(theme, song.key, -2), bar)
    violins.sweep(*opening)
    low = song.add_part("bass", slap_bass, -18, room=0, duck=0.45)
    low.play(bass(loop, "1e 8e 1e. 8s re 8e 5e 7e", 31), 8, times=6).play(
        bass(loop, "1e 8e 1e. 8s re 8e 5e 7e", 31), 40, times=4
    )

    talk = "re 5e 6e 7e 2'q. 7e | 5q re 2e 3q rq | re 3e 5e 6e 1'q. 6e | 7e 6e 5e 3e 5q rq"
    shout = song.lead("lead", talking_lead, -19.5, room=0.15, echo=0.2)
    shout.play(melody(talk, song.key, 4), 24, times=2).play(melody(talk, song.key, 4), 48, times=2)

    drums = song.drums("house", 0.5)
    drums.play({"kick": FLOOR}, 4, 28)
    drums.play({"kick": FLOOR}, 40, 16)
    drums.play({"open_hat": OFFBEAT, "clap": "....x... ....x..."}, 16, 16)
    drums.play({"open_hat": OFFBEAT, "clap": "....x... ....x...", "tambourine": "x.xxx.xx x.xxx.xx"}, 40, 16)
    drums.hit("riser", 38.2)
    for bar in (16, 40):
        drums.hit("crash", bar, 0.7)
    last = chart("Cmaj9")
    keys.play(pads(last, 52, 71), 56)
    low.play(bass(last, "1h rh", 31), 56)
    drums.hit("kick", 56)
    drums.hit("crash", 56, 0.6)
    return song


def zuidas_after_hours() -> Song:
    song = Song(
        "Zuidas After Hours", 131, "G minor", balance="club", room="studio", swing=0.13, swing_unit=0.25
    )
    verse = chart("Gm9 | Ebmaj9 | Cm9 | D7#9")
    middle = chart("Ebmaj9 | F13 | Gm9 | %")

    stabs = song.add_part("organ", organ, -21, room=0.2, echo=0.15)
    stabs.play(comp(verse, "x-.x..x- ..o.x-..", 55, 74), 0, times=5).play(
        comp(verse, "x-.x..x- ..o.x-..", 55, 74), 28, times=5
    )
    haze = song.add_part("pad", warm_pad, -23, room=0.4)
    haze.play(pads(middle, 53, 72), 20, times=2)
    low = song.add_part("bass", sub_bass, -17.5, room=0)
    wobble = "1q re 1s 1s rq 8e 5e | 1e. 1s re 7,e 1q rq"
    low.play(bass(verse, wobble, 31), 4, times=4).play(bass(middle, "1h. 5q", 31), 20, times=2)
    low.play(bass(verse, wobble, 31), 28, times=5)

    hook = "5e re 1'e 7e re 5e 3q | 5e re 1'e 3'e rh | 3'e re 1'e 5e re 3e 4q | #7e re 2'e 4'e rh"
    tune = song.lead("vibes", vibraphone, -19, room=0.2, echo=0.28)
    tune.play(melody(hook, song.key, 4), 8, times=2)
    tune.play(melody("5'h 3'q 2'q | 1'h 6q 1'q | 2'w | 1'h 5h", song.key, 4), 20, times=2)
    tune.play(melody(hook, song.key, 4), 32, times=3)
    double = song.add_part("marimba", marimba, -24, room=0.2, pan=0.3)
    double.play(melody(hook, song.key, 5), 36, times=2)

    drums = song.drums("breaks", 0.5)
    skip = {"kick": "x....... ..x.....", "snare": "....x... ....x...", "hat": "..x..ox. x.xo..x."}
    drums.play(skip, 4, 15)
    drums.play(skip | {"snare": "....x..o .o..x.xx"}, 19)
    drums.play({"rim": "....x... ....x...", "shaker": "x.oxx.ox x.oxx.ox"}, 20, 8)
    drums.play(skip | {"shaker": "x.oxx.ox x.oxx.ox"}, 28, 20)
    last = chart("Gm9")
    stabs.play(pads(last, 55, 74), 48)
    low.play(bass(last, "1w", 31), 48)
    drums.hit("kick", 48)
    return song


def tide_table() -> Song:
    """One arpeggio that keeps coming back a bit higher up the beach."""
    song = Song("Tide Table", 120, "B minor", balance="club", room="hall", echo_beats=0.75)
    harmony = chart("Bm | % | Gadd9 | % | Dadd9 | % | A/C# | %")

    water = song.add_part("arpeggio", pluck_synth, -19.5, room=0.25, echo=0.35, duck=0.3)
    water.play(arpeggio(harmony, "0 2 1 3 2 4 3 1", 0.25, 57, 76), 0, times=8)
    water.sweep((0, 350), (24, 2_500), (32, 900), (40, 7_000), (64, 7_000))
    haze = song.add_part("pad", supersaw, -23, room=0.35, duck=0.5)
    haze.play(pads(harmony, 54, 74), 8, times=7).sweep(
        (8, 400), (24, 1_800), (32, 700), (40, 3_500), (64, 3_500)
    )
    low = song.add_part("bass", round_bass, -18, room=0, duck=0.5)
    low.play(bass(harmony, "re 1e re 1e re 1e re 1e", 35), 16, times=2).play(
        bass(harmony, "re 1e re 1e re 1e re 8e", 35), 40, times=3
    )
    sub = song.add_part("sub", sub_bass, -23, room=0)
    sub.play(bass(harmony, "1w", 23), 32)

    long_line = "3'w | 2'h 1'h | 7w | 1'h. 2'q | 3'h. 2'q | 5'w | 4'h. 3'q | 2'w"
    lead = song.lead("lead", soft_lead, -19, room=0.35, echo=0.25)
    lead.play(melody(long_line, song.key, 4), 32).play(melody(long_line, song.key, 4), 48, times=2)
    picks = song.add_part("guitar", guitar, -25, pan=-0.3, room=0.3, echo=0.2)
    picks.play(arpeggio(harmony, "4 . 3 . 2 . 3 .", 0.5, 57, 76, ring=2), 40, times=3)

    drums = song.drums("house")
    drums.play({"kick": FLOOR}, 8, 24)
    drums.play({"hat": OFFBEAT, "shaker": "xoxoxoxo xoxoxoxo"}, 16, 16)
    drums.play(
        {"kick": FLOOR, "open_hat": OFFBEAT, "clap": "....x... ....x...", "shaker": "xoxoxoxo xoxoxoxo"},
        40,
        24,
    )
    drums.hit("riser", 38.2)
    drums.hit("crash", 40, 0.7)
    drums.hit("crash", 56, 0.6)
    song.fade_out(56, 64)
    return song
