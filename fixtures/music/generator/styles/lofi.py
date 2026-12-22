"""Lo-fi hip hop: tired drums, tape that isn't quite steady, chords with a ninth in them."""

from functools import partial

from effects import tremolo
from instruments import (
    clarinet,
    electric_piano,
    felt_piano,
    flugelhorn,
    glass_pad,
    guitar,
    kalimba,
    music_box,
    nylon_guitar,
    piano,
    soft_lead,
    sub_bass,
    upright_bass,
    vibraphone,
)
from notation import arpeggio, bass, chart, comp, fingerpick, melody, pads
from song import Song

panner = partial(tremolo, hertz=3.8, depth=0.28)


def dusty(name: str, bpm: float, in_key: str, wear: float = 0.8, dust: float = 1.0, **settings) -> Song:
    song = Song(name, bpm, in_key, balance="warm", room="studio", **settings)
    song.tape_wear, song.dust = wear, dust
    return song


def rainy_tram_window() -> Song:
    song = dusty("Rainy Tram Window", 74, "Eb major", swing=0.13, swing_unit=0.25)
    verse = chart("Abmaj9 | Gm7 C7b9 | Fm9 | Bb13 Bb7b9")
    bridge = chart("Cm9 | Fm9 | Dbmaj9 | Bb13sus4 Bb13")
    ending = chart("Abmaj9 | Gm7 C7b9 | Fm9 Bb13 | Ebmaj9")

    keys = song.add_part("keys", electric_piano, -23, room=0.2, effect=panner)
    rocking = "x--.o..x --.x...."
    keys.play(pads(verse, 51, 70), 0).play(comp(verse, rocking, 51, 70), 4, times=2)
    keys.play(comp(bridge, "x-----.x ----o---", 51, 70), 12).play(comp(verse, rocking, 51, 70), 16, times=2)
    keys.play(pads(ending, 51, 70), 24)

    low = song.add_part("bass", upright_bass, -19, room=0.04)
    line = "1q. 1e rq 5e 8e | 1q. 5e 1q 5e ae"
    low.play(bass(verse, line), 4, times=2).play(bass(bridge, "1q. 5e 8q 5q"), 12)
    low.play(bass(verse, line), 16, times=2).play(bass(ending, "1h 5h"), 24)

    first = "re 5e 1'e 2'e 3'q. 2'e | 2'q 7e 5e 3h | re 4e 6e 1'e 2'q. 1'e | 7q. 6e 5h"
    answer = "re 5e 1'e 2'e 5'q. 3'e | 2'q 7e 5e 3'h | re 4e 6e 1'e 3'q 2'q | 2'e. 1's 7q 5h"
    middle = "3'q. 2'e 1'q 5q | 1'q. 6e 4h | 4e 6e 1'e 2'e 1'h | 1'h 7q. 5e"
    last = "re 5e 1'e 2'e 3'q. 2'e | 2'q 7e 5e 3h | 1'q 6q 7q 2'q | 1'w"
    tune = song.lead("tune", felt_piano, -18.5, room=0.28, echo=0.1)
    tune.play(melody(f"{first} | {answer}", song.key), 4).play(melody(middle, song.key), 12)
    tune.play(melody(f"{first} | {answer}", song.key), 16).play(melody(last, song.key), 24)

    strings = song.add_part("guitar", nylon_guitar, -27, pan=0.35, room=0.3)
    strings.play(arpeggio(verse, "0 2 3 2 4 3 2 1", 0.5, 55, 74, ring=2), 16, times=2)

    drums = song.drums("dusty")
    beat = {"kick": "x.....x. ..x.....", "snare": "....x... ....x...", "hat": "x.o.x.oo x.o.x.o."}
    drums.play({"hat": beat["hat"]}, 3)
    drums.play(beat, 4, 7)
    drums.play(beat | {"snare": "....x... ....x.oo"}, 11)
    drums.play({"kick": beat["kick"], "rim": beat["snare"], "hat": "x...x... x...x..."}, 12, 4)
    drums.play(beat | {"kick": "x..o..x. ..x....."}, 16, 8)
    drums.play({"kick": "x....... ........", "hat": "x...x... x...x..."}, 24, 2)
    song.slow_down(25, 27, 0.8)
    return song


def vending_machine_at_night() -> Song:
    song = dusty("Vending Machine at Night", 82, "F# minor", wear=0.6, dust=0.6, swing=0.05, swing_unit=0.25)
    verse = chart("F#m9 | C#m7 | Dmaj9 | E6")
    lift = chart("Bm9 | C#m7 | F#m9 | %")

    haze = song.add_part("haze", glass_pad, -27, room=0.4)
    haze.play(pads(verse, 54, 74), 0, times=3).play(pads(lift, 54, 74), 12).play(
        pads(verse, 54, 74), 16, times=4
    )
    chords = song.add_part("vibes", vibraphone, -25, room=0.3, pan=-0.2)
    chords.play(comp(verse, "x.....x. ...o....", 54, 73), 4, times=2)
    chords.play(comp(verse, "x.....x. ...o....", 54, 73), 16, times=4)

    first = "5e re 1'e. 7s 5q 3q | 4e 5e rq 7e 5e 4e 2e | 3e 5e re 7e 5q 3q | 2e 4e re 5e 4h"
    second = "5e re 1'e. 7s 1'q 3'q | 2'e 7e rq 5h | 3'e 1'e re 7e 5q 3q | 4e 5e re 7e 1'h"
    tune = song.lead("tune", kalimba, -19, room=0.3, echo=0.22)
    tune.play(melody(first, song.key, 5), 2 + 2).play(melody(second, song.key, 5), 8)
    tune.play(melody(f"{first} | {second}", song.key, 5), 16).play(melody(first, song.key, 5), 24, times=2)
    answer = "1'h 3'q 2'q | 4'e. 3's 2'q 7h | 1'w | 5q 7q 1'h"
    song.lead("answer", soft_lead, -20, room=0.35, echo=0.2).play(melody(answer, song.key), 12)

    low = song.add_part("bass", sub_bass, -19, room=0)
    low.play(bass(verse, "1q. 1e rq 5e 8e"), 4, times=2).play(bass(lift, "1h. 5q"), 12)
    low.play(bass(verse, "1q. 1e rq 5e 8e"), 16, times=4)

    drums = song.drums("dusty")
    slow = {"kick": "x......x ..x.....", "snare": "........ x.......", "hat": "x.x.x.x. x.xxx.x."}
    drums.play(slow, 4, 8)
    drums.play({"snap": "........ x.......", "shaker": "x.o.x.o. x.o.x.o."}, 12, 4)
    drums.play(slow | {"kick": "x......x ..x...o.", "shaker": "..o...o. ..o...o."}, 16, 16)
    song.fade_out(27, 32)
    return song


def cafe_creme_a_minuit() -> Song:
    song = dusty("Café Crème à Minuit", 98, "Bb major", beats_per_bar=3, wear=0.7, swing=0.08)
    verse = chart("Bbmaj7 | Gm7 | Cm9 | F13 | Dm7 | G7b9 | Cm7 | F7b9", 3)
    refrain = chart("Ebmaj7 | Ebm6 | Bbmaj7/D | G7b9 | Cm7 | F7 | Bbmaj9 | %", 3)

    hands = song.add_part("guitar", nylon_guitar, -23, pan=-0.2, room=0.2)
    picking = "0 3 2 4 2 3"
    for bar, harmony in ((0, verse), (8, verse), (16, refrain), (24, verse), (32, refrain)):
        hands.play(fingerpick(harmony, picking, 0.5, ring=2.5, lowest=43), bar)
    low = song.add_part("bass", upright_bass, -20, room=0.05)
    for bar, harmony in ((8, verse), (16, refrain), (24, verse), (32, refrain)):
        low.play(bass(harmony, "1h 5q | 1q. 5e aq", beats_per_bar=3), bar)

    first = "3h 4e 5e | 6q. 5e 3q | 4h 3e 2e | 3h. | 2q 3q 5q | #1'q. 6e 3q | 4q 6q 1'q | 7h rq"
    second = "1'h 7e 6e | b6h 1'q | 5h 3q | #1'q. 3'e 5q | 4q. 5e 6q | 7q 6q 4q | 1'h. | 5q 3q rq"
    tune = song.lead("tune", clarinet, -19, room=0.3)
    tune.play(melody(first, song.key, 4, 3), 8).play(melody(second, song.key, 4, 3), 16)
    tune.play(melody(second, song.key, 4, 3), 32)
    chimes = song.lead("vibes", vibraphone, -22, pan=0.25, room=0.35)
    chimes.play(melody(first, song.key, 4, 3), 24)

    drums = song.drums("jazz", -1)
    drums.play({"sweep": "x...x...x...", "snare": "....o...o...", "kick": "x..........."}, 8, 32)
    song.slow_down(37, 39, 0.72)
    return song


def second_hand_raincoat() -> Song:
    song = dusty("Second-Hand Raincoat", 88, "C minor", wear=1.0, dust=1.3, swing=0.16, swing_unit=0.25)
    verse = chart("Cm9 | Abmaj7 | Fm9 | G7#5")
    bridge = chart("Ebmaj9 | Dm7b5 G7b9 | Cm9 | Bbm9 Eb13")
    close = chart("Abmaj7 | G7#5 | Cm9 | %")

    chops = song.add_part("piano", piano, -23, room=0.12, pan=-0.15)
    stab = "x-.x..o. ..x-..o."
    chops.play(comp(verse, stab, 50, 69), 0, times=3).play(
        comp(bridge, "x--..... x--...o.", 50, 69), 12, times=2
    )
    chops.play(comp(verse, stab, 50, 69), 20, times=2).play(pads(close, 50, 69), 28)
    chops.sweep((0, 420), (3.9, 420), (4, 6_000))

    low = song.add_part("bass", upright_bass, -18.5, room=0.03)
    walk = "1e. 1s re 1e rq 5e 7e | 1q re 5e 8e 5e 3e ae"
    low.play(bass(verse, walk), 4, times=2).play(bass(bridge, "1q. 1e 1q 5q"), 12, times=2)
    low.play(bass(verse, walk), 20, times=2).play(bass(close, "1h. 5q"), 28)

    first = "5q. 3'e 2'q 1'q | 5h re 1'e 7e 5e | 4q. 6e 1'q 5q | 3q. 4e #7,h"
    second = "5q. 3'e 4'q 3'q | 1'h re 1'e 2'e 3'e | 5'q. 4'e 3'q 1'q | 4'q. 3'e #7h"
    middle = "5e 7e 2'q. 1'e 7q | 1'q 6q #7q 2'q | 3'h 2'e 1'e 5q | 1'q 6q 5h"
    horn = song.lead("horn", flugelhorn, -18.5, room=0.25, echo=0.12)
    horn.play(melody(f"{first} | {second}", song.key), 4)
    strum = song.lead("guitar", guitar, -20, room=0.2, pan=0.2)
    strum.play(melody(middle, song.key), 12, times=2)
    horn.play(melody(f"{first} | {second}", song.key), 20)
    horn.play(melody("5q. 3'e 1'h | 4'q. 3'e #7h | 1'w | rw", song.key), 28)

    drums = song.drums("dusty", 1)
    beat = {"kick": "x..x.... ..x.....", "snare": "....x..o .o..x...", "hat": "x.x.x.x. x.x.x.xo"}
    drums.play(beat, 4, 7)
    drums.play(beat | {"open_hat": "........ ......x."}, 11)
    drums.play(beat | {"kick": "x....... x.x.....", "hat": "..x...x. ..x...x."}, 12, 8)
    drums.play(beat, 20, 8)
    drums.play({"kick": "x....... ........", "snare": "....x... ....x..."}, 28, 2)
    drums.hit("kick", 30, 0.7)
    return song


def interlude_for_sleeping_cats() -> Song:
    song = dusty("Interlude for Sleeping Cats", 72, "Db major", wear=0.5, dust=0.7)
    harmony = chart("Gbmaj9 | Fm7 Bbm9 | Ebm9 | Ab13sus4 Ab7b9 | Gbmaj9 | Fm7 Bbm9 | Ebm9 Ab13 | Dbmaj9 | %")
    song.add_part("keys", electric_piano, -20, room=0.25, effect=panner).play(pads(harmony, 50, 70, 5), 0)
    song.add_part("bass", sub_bass, -24, room=0).play(bass(harmony, "1h 1h"), 0)
    line = "5q 3q 1q. 2e | 3q 5q 1'h | 6q. 5e 4q 3q | 2h 4h | 5q 3'q 1'q. 2'e | 3'q 2'q 1'h | 6q 4q 3'q 7q | 1'h 5h | 3'w"
    song.lead("music box", music_box, -19, room=0.4, echo=0.15).play(melody(line, song.key, 5), 0)
    song.slow_down(6, 8, 0.75)
    return song
