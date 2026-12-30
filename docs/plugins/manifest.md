# Manifest: settings, ports and host API versions

This page covers three parts of a plugin's `manifest.toml`: the settings the app shows for your module, its ports for sound, and `hostApi`.

## Settings

Each `[[settings]]` table is one setting. The app shows them in this order in one dialog, checks what the user enters and keeps the values. A plugin's own settings don't show in that dialog yet (#639).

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
- `connect`: where the app connects the port, see [below](#where-a-port-is-connected). You can leave it out.

A `sidechain` is an input your module only listens to. A plugin that turns the music down while someone talks has the microphone on its sidechain. Nothing of a sidechain may be in what your module puts out.

A module has 50 ports at most.

The connections of your ports are part of the layout. They are saved with it and are in its export:

- When the user turns your module off, or it crashes, its connections stay and are silent. They work again when your module does.
- When the user closes a window of your module, the connections of that window go.
- A connection that would make a loop is refused. For that check, everything that goes into your module comes out of all its outputs again, what goes into a sidechain too.

The app has the ports of your module and connects them, but there is no way yet to send sound through them (#275 and #953).

### Where a port is connected

With `connect` a port says where the app connects it by itself. The user can always connect it to something else, and then the app leaves the port alone.

```toml
[[ports]]
name = "out"
label = "Sound"
type = "output"
connect = { firstOf = ["com.alice.mixer#voice?free", "bus:voice"], else = ["host:master", "host:monitor"] }
```

`connect` is one of these:

- One target, such as `connect = "host:master"`.
- A list. The port is connected to all of them.
- `firstOf`, and `else` if you want. The port is connected to the first target of `firstOf` that is there, or else to all targets of `else`.

These are the targets:

- `host:master`: what the streams get.
- `host:monitor`: what the user hears.
- `bus:cue`: the bus with that name in the layout.
- `com.alice.mixer`: the first port of that module that fits. For an output that is its first input, and for an input or a sidechain its first output.
- `com.alice.mixer#voice`: that port of the module. With `#in` you also get `in.a`, `in.b` and so on, the first one of them. An output goes to a sidechain only when you name it like this.
- `interface:com.alice:crossfader@1#in`: that port of the first module that implements the interface.
- `none`: nothing. It is for an output that has to be silent until the user connects it. Write it as the only target, or as the only one of `else`.

A module can have several windows. Then the port goes to the first one in the layout, and to the next one when that window closes. Put `?free` after a module or an interface to get the first one without a connection. Two windows that ask for `com.alice.mixer?free` get a mixer each when there are two. When every mixer has a connection, they get the next free port of one.

What happens when a target isn't there:

- The port waits for it. When the module or the bus comes, the app connects the port, and on air it tells the user.
- Of a list the other targets are connected.
- An output that reaches nothing goes to `host:monitor`, just like an output without `connect`. The app never sends it to `host:master` when you don't name that.
- An input that reaches nothing is silent.

A target also counts as not there when the user connected that port of the other module by hand, or when the connection would make a loop.

The app never connects the monitor to the master, also not through your module. An output that names nothing goes to `host:monitor`, so a module that listens there and plays on `host:master` would put it on the stream. Of the connections on such a path the last one waits. The order is that of the windows in the layout, and then that of the ports in the manifest. Only the user can make the whole path, by hand. The same goes for a path from the monitor to what an encoder of the user has as its input, which can be your module, another one or a bus. A sidechain isn't part of such a path, because nothing of it is in what your module puts out. For a module with these two ports it is the output that waits:

```toml
[[ports]]
name = "in"
label = "Monitor"
type = "input"
connect = "host:monitor"

[[ports]]
name = "out"
label = "Sound"
type = "output"
connect = "host:master"
```

A module without a window counts as being in every layout for as long as it is installed.

At most 50 targets fit in a list. When a target can't be read, or a list is empty or has the same target twice, the plugin isn't installed and the user sees what is wrong with it.

## Host API versions

`hostApi` says which versions of the host API your module works with. The version of the app that loads it has to be among them.

- `hostApi = "^1.0.0"` works with every 1.x version.
- `hostApi = "^1.1.0"` works with every 1.x version from 1.1 on. Your logic needs that for the log, its settings, languages, timers and messages.
- `hostApi = ">=1.0"` or `hostApi = "*"` works with every version from there on.

With `>=1.0` or `*` your module also loads on host API 2, which may break it. When it can't be loaded there, Streamline tells the user that the module was never tested with this version.
