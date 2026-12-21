"""Chiptune: two pulses, a triangle and some noise, with a few liberties."""

from instruments import (
    chip_lead,
    chip_pulse,
    chip_square,
    chip_square_lead,
    chip_thin,
    chip_triangle,
    electric_piano,
    sub_bass,
    warm_pad,
)
from notation import arpeggio, bass, chart, comp, harmonised, melody, pads
from song import Song


def cartridge(name: str, bpm: float, in_key: str, **settings) -> Song:
    settings = {"room": "room", "room_level": 0.6, "balance": "natural"} | settings
    return Song(name, bpm, in_key, **settings)


def rooftop_garden() -> Song:
    song = cartridge("Rooftop Garden", 140, "C major")
    verse = chart("C | G/B | Am | F | C | Em | F | G")
    bridge = chart("Am | Em | F | C | Dm | Am | D7 | G7")

    low = song.add_part("triangle", chip_triangle, -18, room=0)
    bounce = "1e re 5e re 8e re 5e re"
    order = [(4, verse), (12, verse), (20, bridge), (28, verse), (36, bridge), (44, verse)]
    for bar, harmony in order:
        low.play(bass(harmony, bounce, 36), bar)
    shimmer = song.add_part("arpeggio", chip_thin, -25, room=0.1, pan=0.3)
    shimmer.play(arpeggio(chart("C | G/B | Am | F"), "0 1 2 3 4 3 2 1", 0.25, 60, 77, 3, ring=0.8), 0)
    for bar, harmony in order:
        shimmer.play(arpeggio(harmony, "0 1 2 1", 0.25, 60, 77, 3, ring=0.8), bar)

    first = (
        "5e 1'e 3'e 5'e 4'e 3'e 2'e 1'e | 2'q 5q rq 5e 6e | 1'e re 1'e 7e 1'e 2'e 3'q | 4'e 3'e 1'e 6e rh | "
        "5e 1'e 3'e 5'e 6'e 5'e 3'e 1'e | 7q 3'q rq 5'e 5'e | 6'e 5'e 4'e 3'e 4'e 3'e 2'e 1'e | 2'q 5'q 7q rq"
    )
    middle = (
        "3'q. 1'e 6h | 5'q. 3'e 7h | 6'e 5'e 4'e 5'e 6'q 4'q | 5'q 3'q 1'h | "
        "4'e 3'e 2'e 1'e 2'q 6q | 3'e 2'e 1'e 7e 1'q 6q | #4'q. 5'e 6'q #4'q | 5'e 4'e 2'e 7e 5q rq"
    )
    lead = song.lead("lead", chip_lead, -18.5, room=0.12, echo=0.18)
    lead.play(melody(first, song.key, 4), 4).play(melody(first, song.key, 4), 12).play(
        melody(middle, song.key, 4), 20
    )
    lead.play(melody(first, song.key, 4), 28).play(melody(middle, song.key, 4), 36).play(
        melody(first, song.key, 5), 44
    )
    second = song.add_part("second pulse", chip_square, -23, room=0.1, pan=-0.3)
    second.play(harmonised(melody(first, song.key, 4), song.key, -2), 12).play(
        harmonised(melody(middle, song.key, 4), song.key, -2), 36
    )
    second.play(harmonised(melody(first, song.key, 5), song.key, -5), 44)

    drums = song.drums("chip", 1, room=0.05)
    beat = {"kick": "x...x... x...x...", "snare": "....x... ....x...", "hat": "..x...x. ..x...xx"}
    drums.play(beat, 4, 15)
    drums.play({"snare": "x.x.x.x. xxxxxxxx"}, 19)
    drums.play(beat, 20, 23)
    drums.play({"snare": "x.x.x.x. xxxxxxxx"}, 43)
    drums.play(beat | {"hat": "x.xxx.xx x.xxx.xx"}, 44, 8)
    end = chart("C")
    lead.play(melody("1'e 3'e 5'e 1''e 5'e 1''e rq", song.key, 4), 52)
    low.play(bass(end, "1h 1q rq", 36), 52)
    drums.hit("crash", 52, 0.6)
    song.shape((0, 6), (3.9, 6), (4, 0))
    return song


def boss_of_the_broom_cupboard() -> Song:
    song = cartridge("Boss of the Broom Cupboard", 160, "D minor")
    lair = chart("Dm | Eb | Dm | C#dim7")
    chase = chart("Dm | Bb | Gm | A7 | Dm | Bb | Edim | A7")
    hope = chart("Bb | C | Dm | % | Bb | C | A7sus4 | A7")

    low = song.add_part("triangle", chip_triangle, -17.5, room=0)
    pound = "1s 1s rs 1s 8s rs 1s 1s 1s rs 1s 1s 8s rs 7s 5s"
    low.play(bass(lair, pound, 38), 0, 3).play(bass(chase, "1e 1e 8e 1e 1e 8e 1e 8e", 38), 12, 2)
    low.play(bass(hope, "1e re 5e re 8e re 5e re", 38), 28).play(bass(lair, pound, 38), 36)
    low.play(bass(chase, "1e 1e 8e 1e 1e 8e 1e 8e", 38), 40, 2)
    stabs = song.add_part("pulse", chip_pulse, -23, room=0.1, pan=0.3)
    stabs.play(comp(lair, "x..x..x. ..x.x...", 57, 74, 3).staccato(0.7), 4, 2)
    stabs.play(arpeggio(chase, "0 1 2 3 2 1", 0.25, 57, 76, 3, ring=0.7), 12, 2).play(
        arpeggio(hope, "0 1 2 3 2 1", 0.25, 57, 76, 3, ring=0.7), 28
    )
    stabs.play(comp(lair, "x..x..x. ..x.x...", 57, 74, 3).staccato(0.7), 36).play(
        arpeggio(chase, "0 1 2 3 2 1", 0.25, 57, 76, 3, ring=0.7), 40, 2
    )

    sneak = "1e re b2e 1e re #7,e 1q | b2e re 4e b2e re 1e b2q | 1e re 3e 5e re 3e 1q | #7,e 2e 4e b6e 5e 4e 2e #7,e"
    run = (
        "5e 1'e 3'e 2'e 1'e 7e 1'e 5e | 6e 1'e 3'e 5'e 4'e 3'e 1'q | 4'e 3'e 2'e 1'e 7e 6e 4q | 5e #7e 2'e 4'e 3'e 2'e #7q | "
        "5e 1'e 3'e 2'e 1'e 2'e 3'e 5'e | 6'q 5'e 3'e 1'e 3'e 6q | 4'e 2'e 6e 2'e 4'e 6'e 5'e 4'e | #7'e 5'e 4'e 2'e #7q rq"
    )
    brave = "3'h 4'q 3'q | 2'q. 7e 4'h | 5'h. 3'q | 1'h 5h | 3'h 4'q 6'q | 5'q. 4'e 2'h | 1'h 2'h | #7h. rq"
    lead = song.lead("lead", chip_square_lead, -18.5, room=0.12, echo=0.15)
    lead.play(melody(sneak, song.key, 4), 4, 2).play(melody(run, song.key, 4), 12, 2)
    lead.play(melody(brave, song.key, 4), 28).play(melody(sneak, song.key, 5), 36).play(
        melody(run, song.key, 4), 40, 2
    )
    echoing = song.add_part("echo pulse", chip_thin, -24, room=0.1, pan=-0.35)
    echoing.play(harmonised(melody(run, song.key, 4), song.key, -2), 20).play(
        harmonised(melody(run, song.key, 4), song.key, -2), 48
    )
    echoing.play(harmonised(melody(brave, song.key, 4), song.key, -2), 28)

    drums = song.drums("chip", 1.5, room=0.05)
    drums.play({"kick": "x..x..x. x..x..x.", "hat": "x.x.x.x. x.x.x.x."}, 4, 8)
    beat = {"kick": "x...x.x. x...x.x.", "snare": "....x... ....x..x", "hat": "x.xxx.xx x.xxx.xx"}
    drums.play(beat, 12, 16)
    drums.play({"kick": "x....... x.......", "snare": "....x... ....x...", "hat": "x...x... x...x..."}, 28, 7)
    drums.play({"snare": "xxxxxxxx xxxxxxxx"}, 35)
    drums.play({"kick": "x..x..x. x..x..x."}, 36, 4)
    drums.play(beat, 40, 16)
    for bar in (12, 28, 40):
        drums.hit("crash", bar, 0.6)
    end = chart("Dm")
    low.play(bass(end, "1e 1e rq 1q rq", 38), 56)
    lead.play(melody("1'e 1'e rq 1''q rq", song.key, 4), 56)
    drums.play({"kick": "x.x.....x.......", "crash": "........x......."}, 56)
    return song


def save_point() -> Song:
    song = cartridge("Save Point", 100, "F major", beats_per_bar=3, room="hall")
    verse = chart("Fmaj7 | Am7 | Bbmaj7 | C7sus4 | Dm7 | Am7 | Gm7 | C7", 3)
    turn = chart("Bbmaj7 | C | Am7 | Dm7 | Gm7 | C7 | Fmaj7 | %", 3)
    order = [(0, verse), (8, verse), (16, turn), (24, verse), (32, turn)]
    glow = song.add_part("arpeggio", chip_square, -22, room=0.3, echo=0.2, pan=0.25)
    for bar, harmony in order:
        glow.play(arpeggio(harmony, "0 1 2 3 2 1", 0.5, 57, 74, ring=0.95, velocity=0.5), bar)
    low = song.add_part("triangle", chip_triangle, -20, room=0.05)
    for bar, harmony in order[1:]:
        low.play(bass(harmony, "1h 5q", 41, 3), bar)
    first = "3'h 5'q | 5'q. 3'e 7q | 1'h 6q | 1'q 2'h | 1'h 6q | 5h 7q | 6q 2'q 4'q | 2'h."
    middle = "6'h 4'q | 5'q. 4'e 3'q | 3'q 7q 5'q | 3'q. 2'e 1'q | 2'q 4'q 6'q | 5'q. 4'e 2'q | 3'h. | rh."
    lead = song.lead("lead", chip_lead, -19, room=0.3, echo=0.22)
    lead.play(melody(first, song.key, 4, 3), 8).play(melody(middle, song.key, 4, 3), 16)
    lead.play(melody(first, song.key, 4, 3), 24).play(melody(middle, song.key, 4, 3), 32)
    under = song.add_part("under", chip_thin, -25, room=0.3, pan=-0.3)
    under.play(harmonised(melody(first, song.key, 4, 3), song.key, -2), 24).play(
        harmonised(melody(middle, song.key, 4, 3), song.key, -2), 32
    )
    drums = song.drums("chip", -3, room=0.2)
    drums.play({"hat": "x...o...o..."}, 24, 14)
    end = chart("Bbmaj7 | Fmaj7 | %", 3)
    glow.play(arpeggio(end, "0 1 2 3 4 5", 0.5, 57, 74), 40)
    low.play(bass(end, "1h.", 41, 3), 40)
    lead.play(melody("4'q 3'q 1'q | 5'h. | rh.", song.key, 4, 3), 40)
    song.slow_down(38, 42, 0.65)
    return song


def coin_op_theme() -> Song:
    """Half a minute of attract mode."""
    song = cartridge("Coin-Op Theme", 150, "G major")
    form = chart("G | Em | C | D | G | B7 | C | D7")
    out = chart("C | D | Eb | F")
    low = song.add_part("triangle", chip_triangle, -18, room=0)
    low.play(bass(form, "1e 8e 5e 8e 1e 8e 5e 8e", 43), 0, 2).play(
        bass(out, "1s 1s 8e 1s 1s 8e 1s 1s 8e 1s 1s 8e", 43), 16
    )
    sparkle = song.add_part("arpeggio", chip_thin, -24, room=0.08, pan=0.3)
    sparkle.play(arpeggio(form, "0 1 2 3", 0.25, 62, 79, 3, ring=0.8), 0, 2).play(
        arpeggio(out, "0 1 2 3", 0.25, 62, 79, 3, ring=0.8), 16
    )
    line = (
        "5e 5s 5s 1'e 3'e 2'e 1'e 2'e 3'e | 6e 6s 6s 1'e 3'e 5'q 3'q | 4'e 3'e 2'e 1'e 6e 1'e 4'q | 2'e 1'e 7e 6e 5q rq | "
        "5e 5s 5s 1'e 3'e 5'e 3'e 5'e 6'e | #5'q. 3'e 7h | 1'e 3'e 6'e 5'e 4'e 3'e 1'q | 2'e 4'e 6'e 7'e 5'q rq"
    )
    lead = song.lead("lead", chip_lead, -18, room=0.1, echo=0.12)
    lead.play(melody(line, song.key, 4), 0, 2)
    lead.play(
        melody(
            "1'e 3'e 5'e 1''e 5'q 3'q | 2'e 4'e 6'e 2''e 6'q 4'q | b3'e 5'e b7'e b3''e b7'h | 4'e 6'e 1''e 4''e 1''h",
            song.key,
            4,
        ),
        16,
    )
    second = song.add_part("second pulse", chip_square, -23, room=0.08, pan=-0.3)
    second.play(harmonised(melody(line, song.key, 4), song.key, -2), 8)
    drums = song.drums("chip", 1, room=0.04)
    drums.play({"kick": "x...x... x...x...", "snare": "....x... ....x...", "hat": "x.xxx.xx x.xxx.xx"}, 0, 19)
    drums.play({"snare": "x.x.xxxx x.x.xxxx"}, 19)
    end = chart("G")
    low.play(bass(end, "1q rh.", 43), 20)
    lead.play(melody("5''q rh.", song.key, 4), 20)
    drums.hit("crash", 20, 0.7)
    return song


def after_the_rain() -> Song:
    """The console joins a band."""
    song = cartridge("After the Rain", 126, "A major", balance="club", room="plate", room_level=1.0)
    verse = chart("Dmaj7 | E | C#m7 | F#m7")
    chorus = chart("Dmaj7 | E | F#m7 | A/C# | Dmaj7 | E | A | %")

    haze = song.add_part("pad", warm_pad, -23, room=0.35, duck=0.4)
    keys = song.add_part("keys", electric_piano, -22, room=0.2, pan=-0.2, duck=0.25)
    low = song.add_part("bass", sub_bass, -18, room=0, duck=0.4)
    grit = song.add_part("triangle", chip_triangle, -22, room=0, duck=0.4)
    keys.play(comp(verse, "x..x..x- ..x..x--", 54, 73), 0, 4)
    for bar, harmony in (
        (8, verse),
        (12, verse),
        (16, chorus),
        (24, verse),
        (28, verse),
        (32, chorus),
        (44, chorus),
    ):
        for part, floor in ((low, 28), (grit, 40)):
            part.play(bass(harmony, "1e. 1s re 1e 5e 8e re 5e", floor), bar)
    for bar, harmony in ((16, chorus), (32, chorus), (44, chorus)):
        haze.play(pads(harmony, 54, 74), bar)
    keys.play(comp(verse, "x..x..x- ..x..x--", 54, 73), 24, 2).play(pads(verse, 54, 73), 40)
    keys.play(comp(chorus, "x..x..x- ..x..x--", 54, 73), 44)
    rain = song.add_part("rain", chip_thin, -25, room=0.3, echo=0.3, pan=0.3)
    rain.play(arpeggio(verse, "5 3 4 2 3 1 2 0", 0.25, 61, 78, ring=0.8), 0, 2).play(
        arpeggio(chorus, "5 3 4 2 3 1 2 0", 0.25, 61, 78, ring=0.8), 32
    )
    rain.play(arpeggio(verse, "5 3 4 2 3 1 2 0", 0.25, 61, 78, ring=0.8), 40).play(
        arpeggio(chorus, "5 3 4 2 3 1 2 0", 0.25, 61, 78, ring=0.8), 44
    )

    first = "re 1'e 3'e 5'e re 3'e 1'q | 2'e 7e 5e 7e rh | re 7e 3'e 5'e re 3'e 7q | 1'e 6e 3e 6e rh"
    reply = "re 1'e 3'e 5'e re 6'e 5'q | 2'e 5'e 4'e 2'e rh | re 3'e 5'e 7'e re 5'e 3'q | 3'e 1'e 6e 1'e rh"
    hook = "6'q. 5'e 3'q 1'q | 2'q. 3'e 5'h | 6'q. 5'e 3'q 5'q | 5'h 3'h | 6'q. 5'e 3'q 1'q | 2'q. 3'e 5'q 7'q | 1''h. 5'q | 3'h rh"
    lead = song.lead("lead", chip_lead, -18.5, room=0.18, echo=0.22)
    lead.play(melody(f"{first} | {reply}", song.key, 4), 8).play(melody(hook, song.key, 4), 16)
    lead.play(melody(f"{first} | {reply}", song.key, 4), 24).play(melody(hook, song.key, 4), 32).play(
        melody(hook, song.key, 4), 44
    )
    third = song.add_part("harmony", chip_square, -23.5, room=0.2, pan=-0.3)
    third.play(harmonised(melody(hook, song.key, 4), song.key, -2), 44)

    drums = song.drums("house", 0, room=0.08)
    beat = {
        "kick": "x...x... x...x...",
        "clap": "....x... ....x...",
        "open_hat": "..x...x. ..x...x.",
        "hat": "x.oxx.ox x.oxx.ox",
    }
    drums.play({"kick": "x...x... x...x..."}, 4, 4)
    drums.play(beat, 8, 32)
    drums.play({"clap": "x...x... x.x.xxxx"}, 43)
    drums.play(beat | {"shaker": "xoxoxoxo xoxoxoxo"}, 44, 8)
    for bar in (8, 16, 32, 44):
        drums.hit("crash", bar, 0.55)
    end = chart("Amaj7 | %")
    keys.play(pads(end, 54, 73), 52)
    haze.play(pads(end, 54, 74), 52)
    low.play(bass(end, "1w", 28), 52)
    drums.hit("kick", 52)
    rain.play(arpeggio(end, "7 6 5 4 3 2 1 0", 0.25, 61, 78), 52)
    return song
