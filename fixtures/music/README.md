# Test music

50 songs to listen to while you test Streamline by hand or show it to someone. They are not in git. `generate.sh` makes them.

The generator writes every song from notes: chords, melodies, bass lines and drum patterns, played by synthesized instruments. It uses no samples, loops, soundfonts or existing melodies. The artists, albums and titles are made up, and the covers are drawn by the same script.

The files for the automated tests are in [`fixtures/audio`](../audio). No test, build or CI step uses this folder.

## Making the songs

```sh
fixtures/music/generate.sh                         # all 50, into fixtures/music/out/
fixtures/music/generate.sh ~/Music/streamline      # into another folder
fixtures/music/generate.sh --only jazz,tide_table  # a few songs or styles
fixtures/music/generate.sh --list                  # the names to use with --only
```

You need Python 3.11 to 3.14 and ffmpeg with libmp3lame, libopus and libvorbis. The script installs numpy and scipy (pinned in `requirements.txt`) in a temporary environment and removes it at the end, so it needs a network connection.

A full run takes 10 to 12 minutes and makes 148 MB (measured on a desktop PC, two songs at a time). `--jobs` sets how many songs it makes at once, 2 by default.

The seeds are fixed, so every run gives the same notes. The files don't come out byte for byte the same with another version of ffmpeg.

The script decodes every file after encoding. It checks the length, loudness, true peak, silences, DC offset, tags and cover, and that the long melody notes fit the chord under them. When something is off it prints the problem under the song and exits with 1.

## The songs

Songs are mastered to -14 LUFS with true peaks under -1 dBTP. Five are quieter or louder on purpose, for testing levels and meters:

- "Белая ночь" and "Winter Coat": -20 LUFS
- "The Cartographer's Daughter": -18 LUFS
- "Turbo Kustweg": -9.5 LUFS
- "Substation": -10 LUFS

| Style         | Artist                  | Title                                                                                                                                          | Length | Format        | Trait                                        |
| ------------- | ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- | ------ | ------------- | -------------------------------------------- |
| Lo-fi         | Tobie Vensterbank       | Rainy Tram Window                                                                                                                              | 1:33   | MP3 V2        |                                              |
| Lo-fi         | Tobie Vensterbank       | Café Crème à Minuit                                                                                                                            | 1:16   | Ogg Vorbis q6 | Waltz, accents in the title                  |
| Lo-fi         | Tobie Vensterbank       | Interlude for Sleeping Cats                                                                                                                    | 0:33   | FLAC 16/44.1  | Under 45 s                                   |
| Lo-fi         | Tobie Vensterbank       | Second-Hand Raincoat                                                                                                                           | 1:28   | MP3 V2        | Filtered intro                               |
| Lo-fi         | 眠い信号機              | 夜の自動販売機                                                                                                                                 | 1:34   | Opus 128k     | Japanese tags, fades out                     |
| House         | Okkerhof                | Okkernoot                                                                                                                                      | 3:11   | Opus 128k     | Over 3 min, 32 s of drums at both ends       |
| House         | Okkerhof                | Sunday Stairs                                                                                                                                  | 1:51   | MP3 V2        | Breakdown and build                          |
| House         | Okkerhof                | Velvet Elevator                                                                                                                                | 1:53   | MP3 320k      | Filter intro, cold end                       |
| House         | Delphine Marrowick      | Zuidas After Hours                                                                                                                             | 1:31   | M4A AAC 192k  | Two-step                                     |
| House         | Delphine Marrowick      | Tide Table                                                                                                                                     | 2:08   | Opus 128k     | Slow build, fades out                        |
| Ambient       | Северный Причал         | Белая ночь                                                                                                                                     | 2:13   | FLAC 16/44.1  | Quiet (-20 LUFS), Cyrillic tags              |
| Ambient       | Sifting Estuary         | Low Tide                                                                                                                                       | 3:24   | Opus 128k     | Over 3 min, slow fades, shares its title     |
| Ambient       | Sifting Estuary         | Αργό Κύμα                                                                                                                                      | 2:05   | Opus 128k     | Greek title                                  |
| Ambient       | Sifting Estuary         | First Light over the Reservoir                                                                                                                 | 0:40   | FLAC 24/48    | Under 45 s, 24-bit                           |
| Ambient       | (none)                  | Untitled Sketch                                                                                                                                | 1:17   | MP3 V2        | No artist, no album, no cover                |
| Synthwave     | Coastal Modem           | Night Drive to Nowhere                                                                                                                         | 1:33   | MP3 V2        | Cold end                                     |
| Synthwave     | Coastal Modem           | Magnetic Boulevard                                                                                                                             | 3:00   | MP3 V2        | Over 3 min, changes key                      |
| Synthwave     | Coastal Modem           | Polaroid Summer                                                                                                                                | 1:42   | Opus 128k     |                                              |
| Synthwave     | Coastal Modem           | Arcade Closing Time                                                                                                                            | 1:39   | M4A AAC 192k  | Fades out                                    |
| Synthwave     | Vlaggenmast             | Turbo Kustweg                                                                                                                                  | 1:25   | MP3 320k      | Loud (-9.5 LUFS), cold end, no cover         |
| Jazz          | The Quillfeather Trio   | Quillfeather Blues                                                                                                                             | 1:32   | FLAC 16/44.1  | Twelve-bar blues, swung                      |
| Jazz          | The Quillfeather Trio   | Low Tide                                                                                                                                       | 1:40   | MP3 V2        | Shares its title                             |
| Jazz          | The Quillfeather Trio   | Three Cups Before Nine                                                                                                                         | 1:27   | Ogg Vorbis q6 | Jazz waltz                                   |
| Jazz          | The Quillfeather Trio   | Last Tram Tag                                                                                                                                  | 0:30   | Opus 128k     | Under 45 s, cold end                         |
| Jazz          | Inês Varandela          | Bossa da Varanda                                                                                                                               | 1:31   | MP3 V2        | Bossa nova                                   |
| Funk and soul | Brass Tacks Laundry Co. | Butter Side Up                                                                                                                                 | 1:34   | MP3 V2        | Cold end                                     |
| Funk and soul | Brass Tacks Laundry Co. | Laundromat Strut                                                                                                                               | 1:43   | Opus 128k     | Swung sixteenths                             |
| Funk and soul | Brass Tacks Laundry Co. | Mirrorball Maintenance                                                                                                                         | 1:43   | FLAC 16/44.1  |                                              |
| Funk and soul | Brass Tacks Laundry Co. | Sunday Shoes                                                                                                                                   | 1:43   | MP3 V2        | Twelve-eight ballad                          |
| Funk and soul | Brass Tacks Laundry Co. | Elevator Pitch                                                                                                                                 | 0:27   | MP3 V2        | Under 45 s, cold end                         |
| Drum and bass | Farrow Kite             | Kite Season                                                                                                                                    | 1:45   | MP3 V2        |                                              |
| Drum and bass | Farrow Kite             | Ørkenvind                                                                                                                                      | 3:08   | Opus 128k     | Over 3 min, 55 s before the drums, fades out |
| Drum and bass | Farrow Kite             | Paper Gliders at Dawn                                                                                                                          | 1:38   | M4A AAC 192k  |                                              |
| Drum and bass | Gridline Hum            | Substation                                                                                                                                     | 1:36   | MP3 V2        | Loud (-10 LUFS), no cover                    |
| Drum and bass | Gridline Hum            | Slow Rollers                                                                                                                                   | 1:28   | Ogg Vorbis q6 | Chopped breaks, no cover                     |
| Acoustic      | Wren Haldersby          | Letters from the Allotment                                                                                                                     | 1:35   | MP3 V2        |                                              |
| Acoustic      | Wren Haldersby          | The Slow Train Home from the Coast on the Last Sunday of October, When the Clocks Went Back and Nobody in the Carriage Seemed to Mind the Rain | 2:29   | Opus 128k     | Very long title                              |
| Acoustic      | Wren Haldersby          | Pebble Road                                                                                                                                    | 1:43   | Opus 128k     | Six-eight                                    |
| Acoustic      | Wren Haldersby          | Kitchen Floor Waltz                                                                                                                            | 1:17   | Ogg Vorbis q6 | Waltz                                        |
| Acoustic      | Wren Haldersby          | Winter Coat                                                                                                                                    | 1:48   | FLAC 16/44.1  | Quiet (-20 LUFS), solo piano, loose tempo    |
| Chiptune      | Pixelmuis               | Rooftop Garden                                                                                                                                 | 1:32   | MP3 V2        | Cold end                                     |
| Chiptune      | Pixelmuis               | Boss of the Broom Cupboard                                                                                                                     | 1:26   | Opus 128k     | Cold end                                     |
| Chiptune      | Pixelmuis               | Save Point                                                                                                                                     | 1:22   | M4A AAC 192k  | Lullaby in three                             |
| Chiptune      | (none)                  | Coin-Op Theme                                                                                                                                  | 0:34   | MP3 V2        | Under 45 s, no artist, no album, no cover    |
| Chiptune      | 眠い信号機              | 雨上がり                                                                                                                                       | 1:45   | MP3 V2        | Japanese tags                                |
| Orchestral    | Orkest Vellamar         | The Cartographer's Daughter                                                                                                                    | 3:02   | FLAC 16/44.1  | Over 3 min, quiet (-18 LUFS), wide dynamics  |
| Orchestral    | Orkest Vellamar         | Clockwork Market                                                                                                                               | 1:42   | Opus 128k     | Pizzicato                                    |
| Orchestral    | Orkest Vellamar         | Élégie pour une île                                                                                                                            | 2:02   | M4A AAC 192k  | Accents in the title                         |
| Orchestral    | Orkest Vellamar         | Winter Carousel                                                                                                                                | 1:36   | Opus 128k     | Waltz                                        |
| Orchestral    | Orkest Vellamar         | Harbour at Daybreak                                                                                                                            | 1:43   | Opus 128k     | Slow build                                   |

## Changing or adding a song

- `generator/styles/` has one file per style, with one function per song.
- `generator/notation.py` explains the short notation for chords, melodies and rhythms.
- `generator/instruments.py` and `generator/drums.py` make the sounds.
- `generator/catalogue.py` has the tags and the format of every song. Add a new song there too.

## License

The script and the songs it makes fall under the same license as the rest of Streamline, see [Licensing](../../CONTRIBUTING.md#licensing).
