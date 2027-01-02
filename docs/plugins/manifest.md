# The manifest

Every plugin has a `manifest.toml`. It says what the plugin is, what it uses and what the user can set. It is a [TOML](https://toml.io) file in the folder of your plugin, and it goes into the package as it is.

Here is a window plugin with every field but those of the [settings](#settings), the [ports](#ports) and the [actions](#actions), which have parts of their own below:

```toml
id = "com.alice.jingles"
name = { en = "Jingles", nl = "Deuntjes" }
version = "1.2.0"
author = "Alice"
homepage = "https://example.org/jingles"
hostApi = "^1.2.0"
kind = "window"
singleton = false
implements = ["com.alice:playlist@1"]

[ui]
title = { en = "Player", nl = "Speler" }
windowName = { en = "Main", nl = "Hoofd" }
defaultSize = { width = 480, height = 320 }
minimumSize = { width = 320, height = 200 }
popout = true

[[requires]]
interface = "streamline:deck@1"
access = "control"
```

| Field            | Needed       | What it is                                                            |
| ---------------- | ------------ | --------------------------------------------------------------------- |
| `id`             | yes          | [Which plugin it is](#id)                                             |
| `name`           | yes          | [What the user sees](#name-author-version-and-homepage)               |
| `version`        | yes          | [The version of your plugin](#name-author-version-and-homepage)       |
| `author`         | yes          | [Who made it](#name-author-version-and-homepage)                      |
| `homepage`       | no           | [Your website](#name-author-version-and-homepage)                     |
| `hostApi`        | yes          | [The versions of the host API](#host-api-versions) that it works with |
| `kind`           | yes          | [A window, or none](#kind-and-singleton)                              |
| `singleton`      | no           | [One state for all windows](#kind-and-singleton)                      |
| `[ui]`           | for a window | [The title and the size of the window](#ui)                           |
| `implements`     | no           | [The interfaces that it has for others](#implements)                  |
| `[[requires]]`   | no           | [The interfaces that it uses](#requires)                              |
| `[[settings]]`   | no           | [The settings that the user can change](#settings)                    |
| `[settingsPage]` | no           | [Your own part of the settings dialog](#your-own-part-of-the-dialog)  |
| `[[ports]]`      | no           | [Where sound goes in and out](#ports)                                 |
| `[[actions]]`    | no           | [What the user can do with a key](#actions)                           |

[`streamline-plugin validate`](./getting-started.md#checking) checks the file and says what is wrong and, where it can, on which line. Streamline checks a package by the same rules. A field that isn't on this page is refused, and the file is 64 KiB at most. In TOML, what comes after a `[table]` belongs to that table. So put the fields without one above the first table.

## id

`id` says which plugin it is: who made it, then its name, such as `com.alice.jingles`. Start with something that is yours, such as your domain backwards. Keep it the same in every version, because layouts remember your windows by it.

- Lowercase letters, digits, hyphens and dots, with at least one dot.
- No part between the dots is empty, or starts or ends with a hyphen.
- 100 characters at most.
- It doesn't start with `con.`, `prn.`, `aux.`, `nul.`, `com0.` to `com9.` or `lpt0.` to `lpt9.`. Windows keeps those names for devices.
- `streamline.` at the start is for the plugins that come with Streamline.

## name, author, version and homepage

`name` is what the user sees, such as in the window that installs your plugin and in the list of plugins. It is a text for each language, as in the example above, or one text for all of them: `name = "Jingles"`. A language is two or three lowercase letters such as `nl`, with a region after it if you need one, such as `pt-BR`. `en` has to be there, and a user whose language isn't there sees it.

`name` and `author` are one line of 1 to 100 characters each. Characters that nobody sees, such as those that turn the direction of the text, are refused.

`version` is a [semantic version](https://semver.org) such as `1.2.0` or `2.0.0-beta.1`. `1.2` and `v1.2.0` are refused. It has 100 characters at most.

`homepage` is a `https://` or `http://` address without a user name or password. Before the user installs your plugin, they see it together with the name, version, author and id.

## kind and singleton

With `kind = "window"` your plugin has windows in the layout. It needs `[ui]`, and its package needs a page, `ui/index.js`.

With `kind = "headless"` it has no window and runs in the background. It can't have `[ui]` or `singleton = true`. The user finds its settings behind the gear in the list of plugins, under "Plugins…" in the Settings menu.

With `singleton = true` all windows of your plugin share one state and one set of settings, which belong to the app and not to a layout. The user can still open several windows. It is `false` when you leave it out.

## ui

`[ui]` is only for a window plugin.

- `title`: the [first part of the title](#the-title-of-a-window) of your windows. It is the `name` of your plugin when you leave it out.
- `windowName`: the [second part of the title](#the-title-of-a-window), until the user gives the window a name. There is none when you leave it out.
- `defaultSize`: the size of a new window. You need it.
- `minimumSize`: the window can't get smaller than this. It is 200 x 150 when you leave it out.
- `popout`: whether the window may leave the main window and become a window of its own. It is `true` when you leave it out. Streamline has no way yet for the user to do that.

A size is `{ width = 480, height = 320 }`, in CSS pixels. The frame and the title bar that Streamline draws are in it, so your page gets a bit less. A width is from 200 to 10000 and a height from 150 to 10000. `defaultSize` is not smaller than `minimumSize`.

### The title of a window

The title of a window has two parts, such as "Player: Headphones".

- You choose the first part with `title`, and nobody can change it. It is in the title bar, in the Modules menu and at the start of your [dialogs](./ui.md#dialogs).
- The second part is the name of the window. The user can edit it with a double click on the title. Until they do, you say what it is.

There are three ways to do that:

- For one fixed text, use `windowName`.
- For one that changes, such as the device that the window uses, call `set` as often as you want: [`window_name::set`](./rust-sdk.md#the-name-of-your-window) in your logic, or [`hostApi.windowName.set`](./ui.md#the-name-of-your-window) in your page.
- For a letter or a number that no other window of your plugin has, call `set_first_free` or `setFirstFree` in the same places.

What you `set` comes before `windowName`. A name that the user gave comes before both, and it stays when your plugin gets an update. When the user empties it, yours is back.

Streamline keeps the last name that you `set`, also after an update of your plugin. So when a new version only has `windowName`, its windows keep the old name until you `set` an empty text once. Names that you `set` are gone when a new version is a `singleton` and the one before it wasn't, or the other way round.

`title` and `windowName` follow the same rules as `name`: one text, or one for each language with at least `en`, of 1 to 100 characters on one line. When your plugin gives no name, or stops before it does, the title is only the first part.

When the user points at the title for 2 seconds, they see the `name` of your plugin.

## implements

`implements` has the interfaces that your plugin offers to others, such as `["com.alice:playlist@1"]`. Each one is:

- an [interface of the app](./interfaces.md), such as `streamline:now-playing-source@1`, or
- [one of your own](./own-interfaces.md). Its name starts with your `id` without the last part, so `com.alice.jingles` can have `com.alice:playlist@1`. A WIT file in `interfaces/` describes it.

Your [logic](./rust-sdk.md) does the commands and shows the state, so a plugin with `implements` needs logic.

An interface is written as `maker:name@major`, such as `com.alice:playlist@1`, here and in `requires`:

- The maker and the name have lowercase letters, digits and hyphens. Both start with a letter.
- The maker can have dots too. A hyphen or a dot has a letter or a digit on both sides.
- The major version is a whole number from 1.
- All of it is 100 characters at most.

## requires

Each `[[requires]]` table names one interface of the app or of another plugin that yours uses, as in the example above.

- `interface`: its name with the major version, such as `streamline:deck@1`.
- `access`: `read` gives its state and events, and of the Library also `readList` and `findSongs`, which change nothing. `control` gives its state, its events and every command.

Name each interface once. Your plugin doesn't run when neither the app nor an installed plugin has the interface. `validate` refuses a `streamline:` interface that your version of Streamline doesn't have.

In `implements` and in `requires`, two interfaces can't have the same name in WIT, which writes `com.alice` as `com-alice`.

## Settings

Each `[[settings]]` table is one setting. The app shows them in this order in one dialog, checks what the user enters and keeps the values. A change is saved at once.

The user opens the dialog with the gear in the title bar of your window. For a module without a window it is behind the gear in the list of plugins, under "Plugins…" in the Settings menu.

```toml
[[settings]]
key = "showTitles"
label = { en = "Show titles", nl = "Titels tonen" }
type = "switch"
default = true

[[settings]]
key = "fadeOut"
label = "Fade out"
type = "number"
minimum = 0
maximum = 10
step = 0.5
unit = "s"
default = 3

[[settings]]
key = "order"
label = "Order"
type = "choice"
choices = [
    { value = "title", label = { en = "Title", nl = "Titel" } },
    { value = "artist", label = { en = "Artist", nl = "Artiest" } },
]
default = "title"

[[settings]]
key = "greeting"
label = "Greeting"
type = "text"
maxLength = 80
default = ""
```

Every setting has these fields:

- `key`: the name your module reads the value by. Letters and digits, a letter first, 100 characters at most. No two settings have the same key.
- `label`: a text, or one per language with at least `en`. One line of 100 characters at most.
- `type`: `switch`, `number`, `choice` or `text`.
- `default`: the value until the user picks another. It has to fit the setting.
- `shared` (optional): whether all windows of the module have one value. It is true for a singleton and a headless module, and false for any other. A headless module can't set it to `false`.
- `form` (optional): `false` leaves the setting out of the form, because your own part of the dialog shows it. It is true without it.

The other fields depend on the type. A field of another type is refused.

| Type     | Fields                                                              |
| -------- | ------------------------------------------------------------------- |
| `switch` | none. `default` is `true` or `false`                                |
| `number` | `minimum`, `maximum`, `step`, and optionally `unit`                 |
| `choice` | `choices`: 1 to 50 tables with a `value` of their own and a `label` |
| `text`   | `maxLength`: 1 to 1000 characters. `default` is one line            |

The `value` and the `label` of a choice are one line each, and so is the `default` of a text.

For a number, `minimum` and `maximum` are from -1000000000 to 1000000000 and `step` is from 0.000001 to 1000000000. `nan` and `inf` are refused. The `step` can't be tiny next to the numbers: `minimum` and `maximum` are at most 1000000000000 steps away from 0. With a `maximum` of 1000000000 the smallest `step` is 0.001. A value has to be `minimum` plus a whole number of steps, so with `minimum = 1` and `step = 2` the values are 1, 3, 5 and so on. A `unit` has 16 characters at most.

A module has 50 settings at most.

When an update of your module changes a setting, a value the user saved may no longer fit. The app then shows the default.

The logic of your module reads the values with `list` of `streamline:host/settings`, and hears of a change when it exports `streamline:host/settings-listener`. The Rust SDK has [`settings::read`](./rust-sdk.md#settings) for it. The logic always gets values that fit the manifest.

### Your own part of the dialog

Is the form not enough, such as for a list of folders or a color that the user picks? Then you can draw a part of the dialog yourself, below the form:

```toml
[[settings]]
key = "color"
label = "Color"
type = "text"
maxLength = 20
default = "#a4654a"
form = false

[settingsPage]
height = 160
```

`height` is in pixels, from 40 to 600. The dialog keeps this room free from the start and never changes it, so nothing around your part moves. What doesn't fit scrolls in it.

The package then has a `ui/settings.js` as well, also for a module without a window. [The web UI of a module](./ui.md#your-own-part-of-the-settings-dialog) says what goes in it. The values are still settings of the manifest: the app checks and keeps them, and your logic reads them as before. `form = false` needs a `[settingsPage]`. When your part can't show, because it didn't load in 10 seconds or your module crashed, the form shows these settings in its place.

### No passwords

A `text` setting is not for a password or a token. The app keeps it as plain text and shows it on screen. Passwords belong to the secrets API of the host, which keeps them away from plugins. The host API doesn't have a secrets API yet (#836).

## Ports

A port is where sound goes into your module or comes out of it. Each `[[ports]]` table is one port:

```toml
[[ports]]
name = "in"
label = { en = "Music", nl = "Muziek" }
type = "input"

[[ports]]
name = "sc"
label = { en = "Listens to", nl = "Luistert naar" }
type = "sidechain"

[[ports]]
name = "out"
label = { en = "Sound", nl = "Geluid" }
type = "output"
```

Every port has these fields:

- `name`: what the routing graph knows the port by. Letters and digits, a letter first, and dots in between as in `in.a`. It has 100 characters at most, and no other port of the module has the same name.
- `label`: a text, or one per language with at least `en`. One line of 100 characters at most.
- `type`: `input`, `output` or `sidechain`.

A `sidechain` is an input your module only listens to. A plugin that turns the music down while someone talks has the microphone on its sidechain. Nothing of a sidechain may be in what your module puts out.

A module has 50 ports at most.

Streamline checks the ports, but doesn't connect them yet (#203).

## Actions

An action is something that the user can do in your module with a key on the keyboard. You say which actions there are and what each one does. The user picks the key. Your module never gets to see keys, only its own actions.

Each `[[actions]]` table is one action. It names a command of an interface that your plugin [`implements`](#implements):

```toml
id = "com.alice.ducker"
name = "Ducker"
version = "1.0.0"
author = "Alice"
hostApi = "^1.2.0"
kind = "headless"
implements = ["com.alice:ducker@1"]

[[actions]]
id = "next"
label = { en = "Next preset", nl = "Volgende instelling" }
interface = "com.alice:ducker@1"
command = "nextPreset"

[[actions]]
id = "duck"
label = { en = "Turn the music down", nl = "Muziek zachter zetten" }
interface = "com.alice:ducker@1"
command = "duck"
releaseCommand = "stopDucking"
```

Every action has these fields:

- `id`: what Streamline keeps the key of the user with, so keep it the same in every version. Letters and digits, a letter first, 100 characters at most. No two actions have the same id.
- `label`: what the user sees. A text, or one per language with at least `en`. One line of 100 characters at most.
- `interface`: one from `implements`. An action is always for your own module.
- `command`: what your module gets when the key goes down. Write it as in JSON, so `next-preset` in your WIT file is `nextPreset` here.
- `releaseCommand` (optional): what your module gets when the key goes up again. With it the action goes on for as long as the user holds the key.

A key has nothing to give, so these commands take no arguments, or only ones that can be left out. A module has 50 actions at most. A package with a mistake in its actions is refused when the user installs it.

Your [logic](./rust-sdk.md) gets the command like one that another module sends. The user picks a key for an action in one window of your plugin, and only that window gets the command. The windows of a `singleton` share their keys.

For an action with a `releaseCommand` you can count on this:

- After each `command` comes one `releaseCommand`, and never the other way round. That is also so when your module refused the first one.
- A key that the user holds doesn't repeat the command.
- The release also comes when your module has to stop, because its window is closed, the user turns it off or an update takes its place. That is so for a key that is still down, and for a release that still waits because your module is busy. You have a second at most for all of them together. The next instance starts after that, and it doesn't hear of the key.
- It doesn't come when your module crashed, when the user removes your plugin or when Streamline quits.

Streamline reads the actions, but the user can't give them a key yet (#328).

## Host API versions

`hostApi` says which versions of the host API your module works with. You need it. The version of the app that loads your module has to be among them.

- `hostApi = "^1.0.0"` works with every 1.x version.
- `hostApi = "^1.1.0"` works with every 1.x version from 1.1 on. Your logic needs that for the log, its settings, languages, timers and messages. So do a `[settingsPage]` and a [dialog](./ui.md#dialogs) of your window.
- `hostApi = "^1.2.0"` works with every 1.x version from 1.2 on. Your logic needs that for [files and connections](./rust-sdk.md#files-and-connections), for [folders](./rust-sdk.md#folders), for [HTTPS](./rust-sdk.md#pages-and-streams-from-a-server), for [background work](./rust-sdk.md#background-work), and when it is made with the Rust SDK. A `title` or a `windowName`, [actions](#actions), and a [name that your page gives](./ui.md#the-name-of-your-window) need it too.
- `hostApi = ">=1.0"` or `hostApi = "*"` works with every version from there on.

With `>=1.0` or `*` your module also loads on host API 2, which may break it. When it can't be loaded there, Streamline tells the user that the module was never tested with this version.
