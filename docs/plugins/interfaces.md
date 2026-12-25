# Interfaces of the app

A module reads and controls another one through an interface. This page has the interfaces that the app itself comes with. The types of their commands are WIT packages in `crates/plugin-api/wit/interfaces`, and `crates/plugin-api/src/interfaces.rs` has the fields and events. A plugin can also bring [interfaces of its own](./own-interfaces.md).

Within a major version an interface only grows. New commands, fields and events can come, and so can new keys in a JSON value and new reasons for a failure. So ignore what you don't know. What is here keeps its name and its type.

## Using one

Say in `manifest.toml` what you need. `read` gives the state and the events, `control` the commands too.

```toml
[[requires]]
interface = "streamline:deck@1"
access = "control"
```

An instance is one window, and its id is the id of that window. `list` of `streamline:host/state` says which there are, and every message of a subscription says which instance it is about. The id stays the same for as long as the window is in the layout, also after a restart of the app.

A plugin that needs an interface which this version of the app doesn't have, such as a later major version, isn't started. Its window says that this version of Streamline doesn't have it, and that a newer one may. The Deck being turned off is not that: your plugin runs then.

A command names the instance that it is for. Logic calls `streamline:deck/client`, which has the instance as its first parameter. The app sends the command of a UI with `module_rpc`, in which the names of commands and arguments are in camelCase: `setVolume` with `{"volume": 1}`. An answer without a value is `null` there.

There can be no Deck at all. The user can close its window, change to another layout, or turn the Deck off. Its state is then gone, and a command answers `unavailable`.

## streamline:deck@1

Plays one song at a time.

### Commands

| Command               | What it does                                                                                                                                                                                             |
| --------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `load(song)`          | Loads a song of the library by its id, and gives the `loadId`. The song waits at its start. A song that is already in the deck stays until the new one is ready, and stays for good when the load fails. |
| `loadIfIdle(song)`    | The same, but only when the deck is empty and nothing is on its way to it. Otherwise it gives nothing, and does nothing.                                                                                 |
| `play()`              | Plays the song from where it is. A song that is still loading plays once it is ready.                                                                                                                    |
| `pause()`             | Stops where the song is.                                                                                                                                                                                 |
| `stop()`              | Stops and goes back to the start, also during a fade-out. The song stays in the deck.                                                                                                                    |
| `eject()`             | Takes the song out at once, also one that plays or is still loading.                                                                                                                                     |
| `seek(seconds)`       | Goes to this many seconds into the song. At the end or past it, a song that plays ends, and a paused one ends at the next `play`.                                                                        |
| `setVolume(volume)`   | Sets the linear gain. 1 is 0 dB, and the most is 1.4125, which is +3 dB.                                                                                                                                 |
| `fadeOut(durationMs)` | Fades a playing song to silence in 1 to 60000 ms, and then takes it out.                                                                                                                                 |

To load a song and play it, send `load` and then `play`. If the load fails, that `play` starts the song that was in the deck before. To play only your own song, wait until `loadId` in the state is the one that `load` gave you, and send `play` then.

There is no question to the user before any of these, also not when the deck is on air. A command that doesn't apply does nothing and gives no error, such as `pause` on an empty deck.

A command can fail with one of the errors of `call-error`. `failed` comes with one of these reasons:

- `playing`: `load` and `loadIfIdle` don't replace a song that plays.
- `unknownSong`: the library doesn't have this song.
- `internal`: the app couldn't look up the song. The log of the app has the cause.
- Any other text says which argument is out of range. It is for a person to read.

`busy` means that modules have too many loads waiting at this moment.

### State

| Field              | Type             | What it is                                                                                                                 |
| ------------------ | ---------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `currentSong`      | object or `null` | `{id, title, artist, album}`. Each can be `null`, except for `title`. `id` is `null` for a file that isn't in the library. |
| `duration`         | number or `null` | The length of the song in seconds. `null` when the deck is empty or the length isn't known.                                |
| `isReady`          | boolean          | The deck has a song, and no load or seek is on its way.                                                                    |
| `isPlaying`        | boolean          | Also true during a fade-out.                                                                                               |
| `isBuffering`      | boolean          | The file is read too slowly, so the song waits.                                                                            |
| `volume`           | number           | The linear gain, from 0 to 1.4125.                                                                                         |
| `acceptsFromQueue` | boolean          | A queue fills this deck. The app has no queue yet, so it is always `false`.                                                |
| `lastStartedAt`    | number or `null` | When the deck last started to play, in milliseconds since 1970.                                                            |
| `loadId`           | number or `null` | The load that brought the song that is in the deck.                                                                        |
| `loadingFile`      | string or `null` | The name of the file that is loading now.                                                                                  |
| `meter`            | string           | For the app itself.                                                                                                        |
| `startFailed`      | boolean          | The deck couldn't start, so it can't play. The other fields may be missing then.                                           |

Two fields are live. They come at most 30 times a second, and only the latest value counts.

| Field      | Type   | What it is                                                                                      |
| ---------- | ------ | ----------------------------------------------------------------------------------------------- |
| `position` | number | Where the song is, in seconds.                                                                  |
| `level`    | object | `{peak: [left, right], rms: [left, right]}`, linear, after the volume of the deck. 1 is 0 dBFS. |

Subtract `position` from `duration` for the time that is left.

### Events

| Event        | Payload                  | When it comes                                                                                                                                                             |
| ------------ | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nearEnd`    | `{loadId, remaining}`    | A playing song has 10 seconds or less left. It comes once, and again when the song went back and gets there another time. It never comes for a song without a `duration`. |
| `ended`      | `{loadId}`               | The song played to its end, or was faded out. The deck is empty by then.                                                                                                  |
| `loadFailed` | `{loadId, reason, file}` | A file couldn't be loaded. `reason` is `missing`, `unreadable`, `empty`, `truncated`, `unsupported`, `unsupported_codec`, `no_audio`, `corrupt` or `busy`.                |

There is no `ended` after `stop`, `eject` or a load that replaces the song. A load that was ejected, or that a newer load replaced before it was ready, has no event at all.

The `loadId` goes up with every load of a deck, also with those of the user. Keep the one that `load` gave you to know your own song again. A higher one in the state or in an event means that another load took its place. It starts at 1 again when the window comes back after it was gone, and when the app starts.

## streamline:now-playing-source@1

Has a title for the listeners. Every Deck window shows this too, under the same id. It has no commands and no events.

| Field           | Type             | What it is                                                                                          |
| --------------- | ---------------- | --------------------------------------------------------------------------------------------------- |
| `nowPlaying`    | object or `null` | `{title, artist, album}`. `artist` and `album` can be `null`.                                       |
| `isPlaying`     | boolean          | Whether it can be heard now. A paused deck keeps its `nowPlaying`.                                  |
| `lastStartedAt` | number or `null` | When it last started, in milliseconds since 1970. The one that started last is the newest.          |
| `sendMetadata`  | boolean          | Whether the title may go to the listeners. A Deck always says `true`, it has no setting for it yet. |
