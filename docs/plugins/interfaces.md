# Interfaces of the app

A module reads and controls another one through an interface. This page has the interfaces that the app itself comes with. Their types are WIT files in `crates/plugin-api/wit/interfaces`: `interface commands` has the commands, and `interface state` the state and the events. [The SDK](./js-sdk.md#the-types-of-the-interfaces) has them in TypeScript, and [the one for logic](./rust-sdk.md#reading-others) in Rust, with the same names. A plugin can also bring [interfaces of its own](./own-interfaces.md).

Within a major version an interface only grows. New commands, fields and events can come, and so can new keys in a JSON value, new optional fields in the types of a command, and new reasons for a failure. So ignore what you don't know. What is here keeps its name and its type, except a field that is "for the app itself". Don't use one of those: it can change or go away in any version, and the SDKs have no type for it.

## Using one

Say in `manifest.toml` what you need. `read` gives the state and the events, and the commands that change nothing, which only [the Library](#streamlinelibrary1) has. `control` gives all of that and every other command.

```toml
[[requires]]
interface = "streamline:deck@1"
access = "control"
```

An instance is one window, and its id is the id of that window. `list` of `streamline:host/state` says which there are, and every message of a subscription says which instance it is about. The id stays the same for as long as the window is in the layout, also after a restart of the app.

A plugin that needs an interface which this version of the app doesn't have, such as a later major version, isn't started. Its window says that this version of Streamline doesn't have it, and that a newer one may. The Deck being turned off is not that: your plugin runs then.

A command names the instance that it is for. Logic calls `streamline:deck/client`, which has the instance as its first parameter. A web UI calls [`hostApi.rpc`](./ui.md#commands), in which the names of commands and arguments are in camelCase: `setVolume` with `{"volume": 1}`. An answer without a value is `null` there.

There can be no Deck at all. The user can close its window, change to another layout, or turn the Deck off. Its state is then gone, and a command answers `unavailable`.

## streamline:deck@1

Plays one song at a time.

### Commands

| Command                 | What it does                                                                                                                                                                                             |
| ----------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `load(song)`            | Loads a song of the library by its id, and gives the `loadId`. The song waits at its start. A song that is already in the deck stays until the new one is ready, and stays for good when the load fails. |
| `loadIfIdle(song)`      | The same, but only when the deck is empty and nothing is on its way to it. Otherwise it gives nothing, and does nothing.                                                                                 |
| `play()`                | Plays the song from where it is. A song that is still loading plays once it is ready.                                                                                                                    |
| `pause()`               | Stops where the song is.                                                                                                                                                                                 |
| `stop()`                | Stops and goes back to the start, also during a fade-out. The song stays in the deck.                                                                                                                    |
| `eject()`               | Takes the song out at once, also one that plays or is still loading.                                                                                                                                     |
| `seek(seconds)`         | Goes to this many seconds into the song. At the end or past it, a song that plays ends, and a paused one ends at the next `play`.                                                                        |
| `setVolume(volume)`     | Sets the linear gain. 1 is 0 dB, and the most is 1.4125, which is +3 dB.                                                                                                                                 |
| `fadeOut(durationMs)`   | Fades a playing song to silence in 1 to 60000 ms, and then takes it out.                                                                                                                                 |
| `playAt(frame)`         | Plans that the song plays from exactly this frame of the audio engine on, and gives the id of the plan.                                                                                                  |
| `stopAt(frame, fadeMs)` | Plans that the song fades to silence in 0 to 60000 ms from exactly this frame on, and is then taken out. Gives the id of the plan.                                                                       |
| `cancelPlan(plan)`      | Takes one of your plans back. It gives `true` when the plan will never run, and `false` when it is over or you have no such plan on this deck.                                                           |

The last three are in [Planning on a frame](#planning-on-a-frame).

To load a song and play it, send `load` and then `play`. If the load fails, that `play` starts the song that was in the deck before. To play only your own song, wait until `loadId` in the state is the one that `load` gave you, and send `play` then.

There is no question to the user before any of these, also not when the deck is on air. A command that doesn't apply does nothing and gives no error, such as `pause` on an empty deck.

A command can fail with one of the errors of `call-error`. `failed` comes with one of these reasons:

- `playing`: `load` and `loadIfIdle` don't replace a song that plays.
- `unknownSong`: the library doesn't have this song.
- `noSong`: `playAt` and `stopAt` need a song in the deck, or one that is on its way to it.
- `tooFarAhead`: the frame of a plan is more than 24 hours away.
- `internal`: the app couldn't look up the song. The log of the app has the cause.

More reasons can come, so ignore one that you don't know: the command failed, and that is all you can tell. An argument that is out of range has no fixed reason yet. The text says which one it is, and is for a person to read.

`busy` means that your plugin has 16 loads on their way, or that all plugins together have 64. The loads of the user don't count. A load is on its way until its song is ready, it failed or it was ejected. One that a newer load replaced counts until the newer one is done. For `playAt` and `stopAt` it means that your plugin has 16 plans, or that all plugins together have 64.

When your plugin stops, is turned off or crashes, its loads that the app didn't look up yet are dropped, and its plans are taken back.

### Planning on a frame

`play` starts a song a few milliseconds after you send it. That is too rough when one song has to follow another without a gap. For that you plan: you say in which frame of the audio engine it has to happen, and the engine does it in exactly that one.

The engine makes the sound in frames, 48,000 a second, and it counts them. `engine.now()` of `hostApi` and `engine::now()` in Rust give the first frame that it hasn't made yet. So this starts a song in 2 seconds:

```js
const frame = (await hostApi.engine.now()) + 2 * 48_000;
const plan = await hostApi.rpc('deck-1', 'streamline:deck@1', 'playAt', { frame });
```

`endsAt` in the state of a deck is the first frame without its song. Give that one to `playAt` of another deck, and its song follows without a gap. With `endsAt - 3 * 48_000` the two play together for the last 3 seconds. To fade the old one out in that time, send it a `stopAt` with the same frame and a `fadeMs` of 3000.

`endsAt` is there from about 10 seconds before the end of the song or of its fade-out, whichever comes first. It is `null` before that, and while the song doesn't play. It changes when the user seeks or fades the song out, and when the file is read too slowly. So when it changes, cancel your plan and make a new one. When it gets `null` the song has stopped or went back, so cancel your plan then too.

Load the next song early, and wait until `isReady` of its deck is `true`.

- A frame that is over is late. The song then plays from the next block of 256 frames on, and the app counts a late event. Plan 200 ms ahead from a page and 100 ms from Rust, and the command is there in time.
- When the song is still loading in its frame, it plays once it is ready. That counts as late too. Until it plays, `cancelPlan`, `pause`, `stop` and `eject` keep it from playing.
- A planned start is for the deck and not for the song. It plays what the deck has in that frame, also when the user loaded another song in the meantime. When the deck is empty by then, nothing plays. A song that has ended or faded out has left the deck, so it doesn't play again.
- When something starts the song before its frame, such as the user or `play`, the planned starts of that deck are taken back. Before their frame they stay over `pause`, `stop` and `eject`.
- A planned stop is for one song: the one that plays when you plan it. When none plays, it is for the newest one on its way, and otherwise for the one that waits in the deck. The stop is taken back as soon as that song leaves the deck, by its end, a fade-out, `eject` or another song. `cancelPlan` gives `false` from then on, as it does for every plan that is gone, and you see another `loadId` in the state. It stays over `pause` and `stop`.
- When a planned start comes during a fade-out, the fade-out is taken back and the song plays on.
- Without a fade, `stopAt` cuts the song off right before its frame. It does nothing when the song doesn't play in that frame. After it the deck is empty and you get `ended`, as with `fadeOut`.
- Another plugin can't cancel your plans. When your plugin stops, crashes or is turned off, its plans are taken back and those of others stay.
- The count goes on when the user picks another sound device. It starts again at 0 with the app, so don't save a frame or the id of a plan for the next time.

Count in frames and not in seconds. The engine runs by the clock of the sound device, and that one is a little faster or slower than the clock of the computer.

A frame is a `u64` in Rust and in WIT. In JavaScript it is a `number`, which is exact up to 2^53. The engine gets there after 5,900 years.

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
| `endsAt`           | number or `null` | The first frame of the engine without the song, when it plays on. See [planning](#planning-on-a-frame).                    |
| `loadId`           | number or `null` | The load that brought the song that is in the deck.                                                                        |
| `loadingFile`      | string or `null` | The name of the file that is loading now.                                                                                  |
| `meter`            | string           | For the app itself.                                                                                                        |
| `startFailed`      | boolean          | The deck couldn't start, so it can't play. The other fields may be missing then.                                           |

Two fields are live. They come at most 30 times a second, and only the latest value counts.

| Field      | Type   | What it is                                                                                      |
| ---------- | ------ | ----------------------------------------------------------------------------------------------- |
| `position` | number | Where the song is, in seconds.                                                                  |
| `level`    | object | `{peak: [left, right], rms: [left, right]}`, linear, after the volume of the deck. 1 is 0 dBFS. |

Subtract `position` from `duration` for the time that is left. To show the `level`, use [a meter](./ui.md#meters).

### Events

| Event        | Payload                            | When it comes                                                                                                                                                             |
| ------------ | ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nearEnd`    | `{loadId, remaining}`              | A playing song has 10 seconds or less left. It comes once, and again when the song went back and gets there another time. It never comes for a song without a `duration`. |
| `ended`      | `{loadId}`                         | The song played to its end, or was faded out. The deck is empty by then.                                                                                                  |
| `loadFailed` | `{loadId, reason, file, byModule}` | A file couldn't be loaded. `reason` is `missing`, `unreadable`, `empty`, `truncated`, `unsupported`, `unsupported_codec`, `no_audio`, `corrupt` or `busy`.                |

`byModule` is `true` when a plugin asked for the load, and `false` when the user did.

The reason `busy` means that too many files hang, such as those on a share that went away. The deck refuses a load of a plugin sooner than one of the user, and leaves the load that is on its way alone then. Try again later.

There is no `ended` after `stop`, `eject` or a load that replaces the song. A load that was ejected, or that a newer load replaced before it was ready, has no event at all.

The `loadId` goes up with every load of a deck, also with those of the user. Keep the one that `load` gave you to know your own song again. A higher one in the state or in an event means that another load took its place. It starts at 1 again when the window comes back after it was gone, and when the app starts.

## streamline:library@1

The songs of the user, in lists. There is one library, and it always runs. The id of its instance is `library`.

When the app starts, your plugin can be there before the library is. A command is `unavailable` then. Subscribe to the interface, and send your first command once you get the state of `library`.

A list is `all-media`, which has every song, or a folder. The folders are in the state, as a tree. The songs aren't, so read those per page with `readList`.

`read` is enough to show all of that. `readList` and `findSongs` change nothing, so they work with it, from your logic and from your page. Every other command needs `control`, and is `denied` without it.

### Commands

| Command                            | What it does                                                                                                                                                                                                                                                   |
| ---------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `readList(query)`                  | Reads a page of a list. The query is `{folderId, text, offset, limit}`. A page has at most 200 entries, and that many when you leave out `limit`. With a `text` it has only the songs with all of those words in their title, artist, album or path.           |
| `findSongs(songs)`                 | Looks up at most 200 songs, each by `{id}` or `{path}`. The answer has them in the same order, with `null` for one that isn't in the library.                                                                                                                  |
| `addFiles(request)`                | Adds at most 200 files and folders to the bottom of a list. The request is `{paths, folderId}`. It gives the `importId`, and the paths that it refused.                                                                                                        |
| `stopAdding(importId)`             | Stops an add, also one that waits. What it added stays.                                                                                                                                                                                                        |
| `removeSongs(songs)`               | Takes at most 1000 songs out of every list, by their ids. The files stay on the disk.                                                                                                                                                                          |
| `deleteFiles(songs, permanently)`  | Deletes the files of at most 200 songs from the disk, and takes the songs out of the library. The files go to the trash, or are gone for good when `permanently` is true.                                                                                      |
| `createFolder(name, parentId)`     | Makes a folder at the bottom of another one, or of the top without `parentId`, and gives its id.                                                                                                                                                               |
| `renameFolder(folderId, name)`     | Gives a folder another name.                                                                                                                                                                                                                                   |
| `moveFolder(request)`              | Moves a folder with everything in it. The request is `{folderId, parentId, beforeId}`. It goes into `parentId`, or to the top without one, above the folder `beforeId` there.                                                                                  |
| `deleteFolder(folderId)`           | Deletes a folder with the folders in it. The songs stay in the library.                                                                                                                                                                                        |
| `addEntries(request)`              | Puts at most 1000 songs in a folder, by their ids and in the order given. The request is `{folderId, songs, beforeId}`. The answer has the id of each new entry in the same order, with `null` for a song that isn't in the library.                           |
| `moveEntries(request)`             | Moves at most 1000 entries to another list, or to another place in their own. The request is `{fromFolderId, entries, toFolderId, beforeId}`. The answer has the ids that the entries have now in the same order, with `null` for one that wasn't in the list. |
| `removeEntries(folderId, entries)` | Takes at most 1000 entries out of a folder, by their ids. The songs stay in the library.                                                                                                                                                                       |

The user isn't asked before any of these, also not before files or folders are deleted. Ask it yourself when your plugin should.

A song is `{id, title, artist, album, duration, path, missing}`. The `id` is the one that `load` of a deck takes. A song gets another id when its file changes, for example when someone edits its tags. The `path` stays the same then, so keep that one when you want to find the song again later. When the file moves, both are new. A folder can have the same song twice. That's why each entry of a page has an `id` of its own next to its `song`.

`addFiles` answers before the files are in the library. Look at `imports` in the state for how far it is. A path has to be whole and can't have `..` in it. A refused path has one of these reasons: `relative`, `networkPath`, `notFound` or `unreadable`. `importId` is `null` when every path was refused.

`deleteFiles` gives `{deleted, failed, removalFailed}`. A song in `failed` keeps its file, for one of these reasons:

- `inDeck`: the song is in a deck, or loads into one.
- `gone`: there is no file any more.
- `inUse`: another program has the file open.
- `noTrash`: the drive has no trash. It works with `permanently`.
- `unknownSong`: the library doesn't have this song.
- `failed`: anything else.

When `removalFailed` is true, the files are deleted but the songs are still in the library. `removeSongs` takes them out.

#### Folders

The name of a folder loses the spaces around it, and is cut to 255 characters. Two folders in the same place can't have the same name, and capitals don't count for that. `createFolder`, `renameFolder` and `moveFolder` fail with `nameTaken` then. They don't join the two folders and don't make up another name, so try one yourself, such as `Jingles (1)`. No folder can be called `All media`.

`moveFolder` puts the folder at the bottom when you leave out `beforeId`, or when that folder is no longer in the place that it goes to. The id of a folder stays the same when it gets another name or another place.

The answer of `createFolder` can come before the new folder is in `folders`.

The user has no limit on how deep, how many or how large the folders are. Every change of a folder sends all of `folders`, and your logic has 128 MiB of memory for everything. With `Followed` of [the Rust SDK](./rust-sdk.md#reading-others) that is enough for about 100,000 folders. With more, logic that follows the library crashes when it gets them.

#### Entries

Use the `id` of an entry to move it, to remove it, or to put something above it with `beforeId`. Without a `beforeId`, or when that entry is no longer there, songs go to the bottom.

An entry keeps its id for as long as it is in its list, also when the user sorts the list or edits the tags of the file. In another list it gets a new id, which is in the answer of `moveEntries`. An id is never used again for another entry.

An old id can come back, for the same song in the same list. That happens when the user undoes one of these:

- They moved songs to another folder, or removed them from one.
- They moved a folder onto one with the same name, which joined the two.

So don't throw away what you keep for an entry as soon as its id is gone.

An id that is no longer in the list isn't an error. `moveEntries` answers `null` for it, and `removeEntries` skips it. `removeEntries` does nothing for a folder that is gone either.

`moveEntries` keeps the order that the entries have in their list, whatever the order of your request.

`all-media` is different in three ways:

- `moveEntries` out of it adds the songs to the folder. They stay in `all-media`.
- `removeEntries` from it takes the songs out of the library and out of every folder, as `removeSongs` does.
- Nothing can be put in it by the id of a song or an entry, because it has every song already. `addEntries` to it, and `moveEntries` to it from a folder, fail with `allMedia`. Moving entries to another place in it is fine.

#### Undo

There is no undo for what a plugin does. The Library has an Undo button for the last change of the user, and your changes don't show up there. That button stays, except when you change something that it is for:

- You move or remove one of the songs that the user moved or added last, or take a song out of the library that they moved, added or removed last.
- You delete the folder that those songs would go back to, or the one that they are in now.
- You move the folder that the user moved last.
- You change the list or the level of folders that the user sorted last.

Putting something where it is already doesn't count.

You can also put a song back in the folder that the user just moved it out of or removed it from, with `addEntries` or `moveEntries`. Undo then leaves your entry alone and doesn't put theirs next to it, and still takes back the rest. When you put back all the songs that they removed, there is nothing left to undo and the button goes away.

If you delete the folder that the user moved last, or the one it was in, the button stays and the Library tells the user that the folder can't go back.

#### Reasons

A command can fail with one of the errors of `call-error`. `failed` comes with one of these reasons:

- `folderGone`: there is no list with this id.
- `nameTaken`: a folder in that place has this name already.
- `nameEmpty`: the name has nothing but spaces.
- `intoItself`: a folder can't go into itself, or into a folder that is in it.
- `allMedia`: `all-media` can't be renamed, moved or deleted, has no folders in it, and takes no songs from a folder.
- `tooDeep`: the folder, or one in it, would be more than 32 levels deep.
- `tooManyFolders`: the library has 10,000 folders.
- `treeTooLarge`: `folders` in the state would take more than 1 MiB as JSON. 10,000 folders fit when their names have 33 letters on average. You can still move and delete folders then, and give them names that aren't longer.
- `tooMany`: you gave more songs, entries or paths than the command takes. Nothing is done then.
- `internal`: something went wrong in the app. The log of the app has the cause.

More reasons can come, so ignore one that you don't know: the command failed, and that is all you can tell.

### Limits

- A plugin can have 16 reads and 16 changes waiting. The next one is `busy`. This counts for each plugin, so one that sends too much doesn't hold up the others.
- A plugin can have 8 adds in `imports`. The next one is `busy`.
- One add runs at a time, and those of the user go first. When the user adds files, an add of a plugin that runs is `waiting` again with the same `total` and `done`, and goes on where it was once the adds of the user are done.
- A change is also `busy` when the database has too much to write. Nothing is changed then, so you can send it again.
- After a change the app waits for as long as that change took, up to 250 ms, before it does your next one. So give all songs in one command instead of one command per song.
- Changes are done in the order in which you send them. So are reads, but a read doesn't wait for your changes. Wait for the answer of a change before you read what it did.
- Changes and adds that wait are dropped when your plugin stops, is turned off or crashes, and when the app quits. The one that runs is finished, and so is an add that waits for one of the user after it had begun. An add that the quit cuts off goes on at the next start.
- A title, artist or album is cut to 1000 characters. A page can still be over the 1 MiB that fits in an answer. It is `too-large` then, so ask for it with a smaller `limit`.
- A search looks at the first 20 words, and at 100 characters of each.

### State

| Field              | Type             | What it is                                                                                                                                                 |
| ------------------ | ---------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `folders`          | array            | The folders of the user as a tree, each `{id, name, children}`, in the order of the user.                                                                  |
| `revision`         | number           | Goes up with every change of a folder or a list.                                                                                                           |
| `imports`          | array            | The adds that run or wait, each `{id, state, total, done, alreadyThere, unreadable}`, in the order in which they are done. Those of the user are here too. |
| `undoSortFolderId` | string or `null` | For the app itself.                                                                                                                                        |
| `undoFolders`      | string or `null` | For the app itself.                                                                                                                                        |
| `undoSongs`        | string or `null` | For the app itself.                                                                                                                                        |

The `state` of an add is `waiting`, `adding`, `diskMissing` or `failed`. Only one is `adding` at a time. The app tries the last two again at its next start. `total` is `null` until the files are counted. `alreadyThere` counts the files that were in the list before, and `unreadable` has the folders that couldn't be read. An add that is done is no longer in `imports`.

### Events

| Event          | Payload                 | When it comes                                                                                                                                                                                                          |
| -------------- | ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `listsChanged` | `{revision, folderIds}` | Songs came into these lists, left them or got another place, or a song in them changed, such as one whose file is missing now. `folderIds` is `null` when more than 200 lists changed, and then it can be any of them. |

The event comes after its `revision` is in the state. Read the pages that you show again when it names their list. After a snapshot you can have missed events, so compare the `revision` with the one you had.

A folder that is made, renamed, moved or deleted has no event. It changes `folders`, and `revision` goes up with it.

A move to the place where a folder or an entry is already, or a rename to the same name, succeeds and changes nothing. So `revision` stays the same, and nothing is sent.

A page that you read while the list changes can miss a song or have one twice. Read the list again when `revision` went up while you read it.

## streamline:master@1

The mix of all decks: what every encoder and the local output get. It has one instance, `master`, which is always there. It has no commands, no events and no other state than its level.

| Field   | Type   | What it is                                                                                                                                       |
| ------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| `level` | object | Live, so at most 30 times a second. `{peak: [left, right], rms: [left, right]}`, linear. 1 is 0 dBFS. To show it, use [a meter](./ui.md#meters). |

## streamline:now-playing-source@1

Has a title for the listeners. Every Deck window shows this too, under the same id. It has no commands and no events.

| Field           | Type             | What it is                                                                                          |
| --------------- | ---------------- | --------------------------------------------------------------------------------------------------- |
| `nowPlaying`    | object or `null` | `{title, artist, album}`. `artist` and `album` can be `null`.                                       |
| `isPlaying`     | boolean          | Whether it can be heard now. A paused deck keeps its `nowPlaying`.                                  |
| `lastStartedAt` | number or `null` | When it last started, in milliseconds since 1970. The one that started last is the newest.          |
| `sendMetadata`  | boolean          | Whether the title may go to the listeners. A Deck always says `true`, it has no setting for it yet. |

The listeners of every stream see the title of one source at a time: of those with both `isPlaying` and `sendMetadata`, the one that started last. When that one stops, the title of the one that still plays comes back. When nothing plays, the last title stays. A title that changes while it plays goes out too, but never more than one every 3 seconds.

Several can play at once, such as two decks. To show one song, take the source that started last, among those that play and have a title. With [`followState`](./js-sdk.md#following-others) that is:

```ts
const song = [...sources.values()]
	.filter((source) => source.isPlaying && source.nowPlaying)
	.sort((one, other) => (other.lastStartedAt ?? 0) - (one.lastStartedAt ?? 0))[0]?.nowPlaying;
```

Any field can be missing, as in a deck that couldn't start. When you send the title to listeners, also leave out the sources with `sendMetadata` `false`.
