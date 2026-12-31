# Manifest: settings, ports and host API versions

This page covers three parts of a plugin's `manifest.toml`: the settings the app shows for your module, its ports for sound, and `hostApi`.

## Settings

Each `[[settings]]` table is one setting. The app shows them in this order in one dialog, checks what the user enters and keeps the values. A change is saved at once.

The user opens the dialog with the gear in the title bar of your window. For a module without a window it is in the Settings menu, under "Modules without a window".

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

- `key`: the name your module reads the value by. Letters and digits, a letter first, 100 characters at most.
- `label`: a text, or one per language with at least `en`. One line of 100 characters at most.
- `type`: `switch`, `number`, `choice` or `text`.
- `default`: the value until the user picks another. It has to fit the setting.
- `shared` (optional): whether all windows of the module have one value. It is true for a singleton and a headless module, and false for any other.
- `form` (optional): `false` leaves the setting out of the form, because your own part of the dialog shows it. It is true without it.

The other fields depend on the type. A field of another type is refused.

| Type     | Fields                                                              |
| -------- | ------------------------------------------------------------------- |
| `switch` | none. `default` is `true` or `false`                                |
| `number` | `minimum`, `maximum`, `step`, and optionally `unit`                 |
| `choice` | `choices`: 1 to 50 tables with a `value` of their own and a `label` |
| `text`   | `maxLength`: 1 to 1000 characters. `default` is one line            |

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

## Host API versions

`hostApi` says which versions of the host API your module works with. The version of the app that loads it has to be among them.

- `hostApi = "^1.0.0"` works with every 1.x version.
- `hostApi = "^1.1.0"` works with every 1.x version from 1.1 on. Your logic needs that for the log, its settings, languages, timers and messages. So do a `[settingsPage]` and a [dialog](./ui.md#dialogs) of your window.
- `hostApi = ">=1.0"` or `hostApi = "*"` works with every version from there on.

With `>=1.0` or `*` your module also loads on host API 2, which may break it. When it can't be loaded there, Streamline tells the user that the module was never tested with this version.
