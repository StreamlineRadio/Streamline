"""The fifty songs with their tags. Every name in here is made up."""

from collections.abc import Callable
from dataclasses import dataclass

from song import Song
from styles import acoustic, ambient, chiptune, drum_and_bass, funk, house, jazz, lofi, orchestral, synthwave


@dataclass(frozen=True)
class Album:
    name: str
    artist: str
    year: int
    genre: str
    cover: str | None = None
    """Motif and palette for the cover, or none for an album without one."""


@dataclass(frozen=True)
class Entry:
    compose: Callable[[], Song]
    style: str
    title: str
    codec: str
    album: Album | None = None
    track: int | None = None
    genre: str | None = None
    year: int | None = None
    trait: str = ""

    @property
    def name(self) -> str:
        return self.compose.__name__

    @property
    def artist(self) -> str | None:
        return self.album.artist if self.album else None

    @property
    def file_name(self) -> str:
        label = f"{self.artist} - {self.title}" if self.artist else self.title
        extension = {
            "mp3": "mp3",
            "mp3 320": "mp3",
            "opus": "opus",
            "flac": "flac",
            "flac 24": "flac",
            "aac": "m4a",
            "vorbis": "ogg",
        }
        return f"{label}.{extension[self.codec]}"


KITCHEN = Album("Kitchen Radio Weather", "Tobie Vensterbank", 2021, "Lo-Fi Hip Hop", "hills dusk")
CROSSING = Album("交差点", "眠い信号機", 2023, "Lo-Fi Hip Hop", "dots night")
STAIRWELL = Album("Stairwell Sessions", "Okkerhof", 2018, "House", "arcs citrus")
TIMETABLES = Album("Timetables", "Delphine Marrowick", 2024, "Deep House", "blocks sea")
LOW_WATER = Album("Low Water", "Sifting Estuary", 2016, "Ambient", "waves sea")
NORTH = Album("Полярный день", "Северный Причал", 2011, "Ambient", "waves frost")
DIAL_TONE = Album("Dial Tone Sunsets", "Coastal Modem", 1986, "Synthwave", "sun neon")
KUST = Album("Kustweg", "Vlaggenmast", 1989, "Synthwave")
THREE_WALLS = Album("Three Walls and a Door", "The Quillfeather Trio", 1961, "Jazz", "blocks ochre")
VARANDA = Album("Varanda", "Inês Varandela", 1974, "Bossa Nova", "arcs garden")
SPIN_CYCLE = Album("Spin Cycle Soul", "Brass Tacks Laundry Co.", 1977, "Funk", "dots citrus")
THERMALS = Album("Thermals", "Farrow Kite", 2009, "Drum and Bass", "hills frost")
SUBSTATION = Album("Substation EP", "Gridline Hum", 2005, "Drum and Bass")
ALLOTMENT = Album("Allotment Songs", "Wren Haldersby", 2014, "Folk", "hills garden")
CUPBOARD = Album("Broom Cupboard (Original Game Soundtrack)", "Pixelmuis", 1992, "Chiptune", "pixels night")
SMALL_PLACES = Album("Maps of Small Places", "Orkest Vellamar", 1998, "Soundtrack", "arcs ochre")

LONG_TITLE = (
    "The Slow Train Home from the Coast on the Last Sunday of October, When the Clocks Went Back "
    "and Nobody in the Carriage Seemed to Mind the Rain"
)

SONGS = [
    Entry(lofi.rainy_tram_window, "Lo-fi", "Rainy Tram Window", "mp3", KITCHEN, 1),
    Entry(lofi.cafe_creme_a_minuit, "Lo-fi", "Café Crème à Minuit", "vorbis", KITCHEN, 2, trait="Waltz, accents in the title"),
    Entry(lofi.interlude_for_sleeping_cats, "Lo-fi", "Interlude for Sleeping Cats", "flac", KITCHEN, 3, trait="Under 45 s"),
    Entry(lofi.second_hand_raincoat, "Lo-fi", "Second-Hand Raincoat", "mp3", KITCHEN, 4, trait="Filtered intro"),
    Entry(lofi.vending_machine_at_night, "Lo-fi", "夜の自動販売機", "opus", CROSSING, 1, trait="Japanese tags, fades out"),
    Entry(house.okkernoot, "House", "Okkernoot", "opus", STAIRWELL, 1, trait="Over 3 min, 32 s of drums at both ends"),
    Entry(house.sunday_stairs, "House", "Sunday Stairs", "mp3", STAIRWELL, 2, trait="Breakdown and build"),
    Entry(house.velvet_elevator, "House", "Velvet Elevator", "mp3 320", STAIRWELL, 3, trait="Filter intro, cold end"),
    Entry(house.zuidas_after_hours, "House", "Zuidas After Hours", "aac", TIMETABLES, 1, trait="Two-step"),
    Entry(house.tide_table, "House", "Tide Table", "opus", TIMETABLES, 2, trait="Slow build, fades out"),
    Entry(ambient.white_night, "Ambient", "Белая ночь", "flac", NORTH, 1, trait="Quiet (-20 LUFS), Cyrillic tags"),
    Entry(ambient.low_tide_estuary, "Ambient", "Low Tide", "opus", LOW_WATER, 1, trait="Over 3 min, slow fades, shares its title"),
    Entry(ambient.slow_wave, "Ambient", "Αργό Κύμα", "opus", LOW_WATER, 2, trait="Greek title"),
    Entry(ambient.first_light_over_the_reservoir, "Ambient", "First Light over the Reservoir", "flac 24", LOW_WATER, 3, trait="Under 45 s, 24-bit"),
    Entry(ambient.untitled_sketch, "Ambient", "Untitled Sketch", "mp3", genre="Ambient", trait="No artist, no album, no cover"),
    Entry(synthwave.night_drive_to_nowhere, "Synthwave", "Night Drive to Nowhere", "mp3", DIAL_TONE, 1, trait="Cold end"),
    Entry(synthwave.magnetic_boulevard, "Synthwave", "Magnetic Boulevard", "mp3", DIAL_TONE, 2, trait="Over 3 min, changes key"),
    Entry(synthwave.polaroid_summer, "Synthwave", "Polaroid Summer", "opus", DIAL_TONE, 3),
    Entry(synthwave.arcade_closing_time, "Synthwave", "Arcade Closing Time", "aac", DIAL_TONE, 4, trait="Fades out"),
    Entry(synthwave.turbo_kustweg, "Synthwave", "Turbo Kustweg", "mp3 320", KUST, 1, trait="Loud (-9.5 LUFS), cold end, no cover"),
    Entry(jazz.quillfeather_blues, "Jazz", "Quillfeather Blues", "flac", THREE_WALLS, 1, trait="Twelve-bar blues, swung"),
    Entry(jazz.low_tide_ballad, "Jazz", "Low Tide", "mp3", THREE_WALLS, 2, trait="Shares its title"),
    Entry(jazz.three_cups_before_nine, "Jazz", "Three Cups Before Nine", "vorbis", THREE_WALLS, 3, trait="Jazz waltz"),
    Entry(jazz.last_tram_tag, "Jazz", "Last Tram Tag", "opus", THREE_WALLS, 4, trait="Under 45 s, cold end"),
    Entry(jazz.bossa_da_varanda, "Jazz", "Bossa da Varanda", "mp3", VARANDA, 1, trait="Bossa nova"),
    Entry(funk.butter_side_up, "Funk and soul", "Butter Side Up", "mp3", SPIN_CYCLE, 1, trait="Cold end"),
    Entry(funk.laundromat_strut, "Funk and soul", "Laundromat Strut", "opus", SPIN_CYCLE, 2, trait="Swung sixteenths"),
    Entry(funk.mirrorball_maintenance, "Funk and soul", "Mirrorball Maintenance", "flac", SPIN_CYCLE, 3, genre="Disco"),
    Entry(funk.sunday_shoes, "Funk and soul", "Sunday Shoes", "mp3", SPIN_CYCLE, 4, genre="Soul", trait="Twelve-eight ballad"),
    Entry(funk.elevator_pitch, "Funk and soul", "Elevator Pitch", "mp3", SPIN_CYCLE, 5, trait="Under 45 s, cold end"),
    Entry(drum_and_bass.kite_season, "Drum and bass", "Kite Season", "mp3", THERMALS, 1),
    Entry(drum_and_bass.desert_wind, "Drum and bass", "Ørkenvind", "opus", THERMALS, 2, trait="Over 3 min, 55 s before the drums, fades out"),
    Entry(drum_and_bass.paper_gliders_at_dawn, "Drum and bass", "Paper Gliders at Dawn", "aac", THERMALS, 3),
    Entry(drum_and_bass.substation, "Drum and bass", "Substation", "mp3", SUBSTATION, 1, trait="Loud (-10 LUFS), no cover"),
    Entry(drum_and_bass.slow_rollers, "Drum and bass", "Slow Rollers", "vorbis", SUBSTATION, 2, trait="Chopped breaks, no cover"),
    Entry(acoustic.letters_from_the_allotment, "Acoustic", "Letters from the Allotment", "mp3", ALLOTMENT, 1),
    Entry(acoustic.slow_train_home, "Acoustic", LONG_TITLE, "opus", ALLOTMENT, 2, trait="Very long title"),
    Entry(acoustic.pebble_road, "Acoustic", "Pebble Road", "opus", ALLOTMENT, 3, trait="Six-eight"),
    Entry(acoustic.kitchen_floor_waltz, "Acoustic", "Kitchen Floor Waltz", "vorbis", ALLOTMENT, 4, trait="Waltz"),
    Entry(acoustic.winter_coat, "Acoustic", "Winter Coat", "flac", ALLOTMENT, 5, trait="Quiet (-20 LUFS), solo piano, loose tempo"),
    Entry(chiptune.rooftop_garden, "Chiptune", "Rooftop Garden", "mp3", CUPBOARD, 1, trait="Cold end"),
    Entry(chiptune.boss_of_the_broom_cupboard, "Chiptune", "Boss of the Broom Cupboard", "opus", CUPBOARD, 2, trait="Cold end"),
    Entry(chiptune.save_point, "Chiptune", "Save Point", "aac", CUPBOARD, 3, trait="Lullaby in three"),
    Entry(chiptune.coin_op_theme, "Chiptune", "Coin-Op Theme", "mp3", genre="Chiptune", year=1988, trait="Under 45 s, no artist, no album, no cover"),
    Entry(chiptune.after_the_rain, "Chiptune", "雨上がり", "mp3", CROSSING, 2, genre="Chiptune", trait="Japanese tags"),
    Entry(orchestral.cartographers_daughter, "Orchestral", "The Cartographer's Daughter", "flac", SMALL_PLACES, 1, trait="Over 3 min, quiet (-18 LUFS), wide dynamics"),
    Entry(orchestral.clockwork_market, "Orchestral", "Clockwork Market", "opus", SMALL_PLACES, 2, trait="Pizzicato"),
    Entry(orchestral.elegie_pour_une_ile, "Orchestral", "Élégie pour une île", "aac", SMALL_PLACES, 3, trait="Accents in the title"),
    Entry(orchestral.winter_carousel, "Orchestral", "Winter Carousel", "opus", SMALL_PLACES, 4, trait="Waltz"),
    Entry(orchestral.harbour_at_daybreak, "Orchestral", "Harbour at Daybreak", "opus", SMALL_PLACES, 5, trait="Slow build"),
]  # fmt: skip


def chosen(names: list[str]) -> list[Entry]:
    """The songs with these names, or of these styles. All of them when there are no names."""
    if not names:
        return SONGS
    picked = [
        entry
        for entry in SONGS
        if {simplified(entry.name), simplified(entry.style)} & {simplified(n) for n in names}
    ]
    known = {simplified(label) for entry in SONGS for label in (entry.name, entry.style)}
    unknown = [name for name in names if simplified(name) not in known]
    if unknown:
        raise SystemExit(f"No song or style called {', '.join(unknown)}. Run with --list to see them.")
    return picked


def simplified(name: str) -> str:
    return "".join(letter for letter in name.lower() if letter.isalnum())
