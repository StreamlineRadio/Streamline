# Making a plugin

`streamline-plugin` is a command line tool. It makes a new plugin, builds it, packs it and checks the package.

## Getting it

The tool and the toolkits aren't on crates.io or npm yet, so they come from a clone of Streamline. You need [Rust](https://rustup.rs), the [Node](https://nodejs.org) version in `.nvmrc` and [pnpm](https://pnpm.io) 11 or later.

```bash
git clone https://github.com/StreamlineRadio/Streamline
cd Streamline
pnpm install && pnpm compile
cargo install --locked --path sdk/cli
cd ..
rustup target add wasm32-wasip2
```

The last line is for the logic of your plugin, which is WebAssembly. [A plugin that is only a page](#a-plugin-that-is-only-a-page) has none. Run it outside of the clone, because the clone has its own version of Rust. When you update the clone, repeat the third and the fourth line.

Keep the clone where it is. A new plugin uses the toolkits in it by their path.

## A new plugin

```bash
streamline-plugin new com.alice.jingles
cd jingles
streamline-plugin pack
```

`com.alice.jingles` is the id of your plugin: who makes it, and its name. Start it with something that is yours, such as your domain backwards. The id has lowercase letters, digits and hyphens. `streamline.` at the start is for the plugins that come with Streamline. What is before the name can't be a word of Rust or WIT on its own, such as `static` or `stream`.

`new` makes the folder `jingles`. When there is one already, it stops and changes nothing.

The new plugin has a window with a button. The logic counts the clicks, and the window shows the count. Change it into your own:

| File                         | What it is                                                                     |
| ---------------------------- | ------------------------------------------------------------------------------ |
| `manifest.toml`              | [The manifest](./manifest.md): the id, the name, the version and the settings  |
| `Cargo.toml`, `src/lib.rs`   | [The logic](./rust-sdk.md), in Rust                                            |
| `interfaces/counter.wit`     | [What the logic does and shows](./own-interfaces.md), which the window goes by |
| `ui/`                        | [The window](./js-sdk.md), in Svelte                                           |
| `ui/public/messages/en.json` | [The texts](./ui.md#languages), in English                                     |

The texts are only in English. For another language, copy `en.json` to a file such as `nl.json` and translate what is in it. `hello-window` in `sdk/examples` has two languages.

There is no licence in it. Choose one before you share the plugin.

`sdk/examples` has four more plugins to look at. `hello-window` controls the decks from its window, and `now-playing` shows the song that can be heard now without any logic of its own. `hello-module` and `song-list` have no window: the first one counts songs, and the second one reads and writes files.

### A plugin that is only a page

Does your plugin do everything in its window? Then it needs no logic, and no interface of its own:

```bash
streamline-plugin new com.alice.jingles --page-only
```

It has a window with a button that counts in the page itself. There is no `Cargo.toml`, `src/` or `interfaces/`, and `pack` doesn't need Rust for it. The count is gone when the window closes.

## Building and packing

`streamline-plugin pack` builds the plugin and makes `dist/com.alice.jingles-0.1.0.slplugin`, with the id and the version of the manifest. It always builds first, so the package is never older than your files.

`streamline-plugin build` only builds. When something is wrong in your code, both show what Cargo or `pnpm build` says about it.

Both work in the folder with the `manifest.toml`, and look for these parts:

- With a `Cargo.toml` they build the logic. Without one the package gets logic that does nothing, for a plugin that does everything in its window.
- With a `ui/package.json` they run `pnpm build` in `ui/`, and take what that puts in `ui/dist/`. Without one the files in `ui/` go in the package as they are. That is for a page without a build step, or for the texts of a plugin that has no window.
- The files in `interfaces/` go in the package as they are.

The same files give the same package, byte for byte, in whatever folder your plugin is. The package doesn't say when it was made or where your folders are. Another version of Rust or of a package that you use can make a difference.

The folder of your clone of Streamline can make a difference too: with another one, the code in `logic.wasm` sometimes comes in another order. That ends when the toolkit is on crates.io.

The logic is built without the `RUSTFLAGS` of your terminal. Put flags that your plugin needs under `[target.wasm32-wasip2]` in its `.cargo/config.toml`.

## Checking

```bash
streamline-plugin validate
streamline-plugin validate dist/com.alice.jingles-0.1.0.slplugin
```

The first one checks the `manifest.toml` in this folder, and says on which line it goes wrong.

The second one checks a package, with the code that Streamline itself loads one with. It reads the whole package, compiles the logic, and looks if the logic has what the manifest says and asks for nothing more. `pack` does the same before it writes the file.

It doesn't start the plugin. So it can't find a mistake in your page or a crash in your logic. It also doesn't know whether the user has the other plugins that yours needs.

## The package

A `.slplugin` is a zip with this in it, without a folder around it:

| In the package  | What it is                                                                                                             |
| --------------- | ---------------------------------------------------------------------------------------------------------------------- |
| `manifest.toml` | The manifest                                                                                                           |
| `logic.wasm`    | The logic, as a WebAssembly component. Every package has one                                                           |
| `ui/`           | The web UI. A window needs `ui/index.js`, a `[settingsPage]` `ui/settings.js`, and a dialog with a page `ui/dialog.js` |
| `interfaces/`   | The WIT files of the interfaces that the plugin brings                                                                 |

A package is 200 MB at most, also unpacked, and has 5,000 files and folders at most. The names in it only have letters without accents, digits and common signs, and two names can't differ in only capitals.

## Installing

There are four ways to install a `.slplugin`:

- **Install plugin…** in the Settings menu of Streamline
- dropping the file on the window of Streamline
- opening the file with Streamline
- putting the file in the folder `plugins/drop-in` in the data folder of Streamline. At the next start Streamline shows a message about it, once per file, with a button to install it. After that it is under **Plugins…** in the Settings menu, which also has a button that opens the folder

Each one opens the same window. It shows the name, version, maker, website and id from your manifest, and says that installing a plugin is at the user's own risk. The user has to agree. Then Streamline keeps a copy of the package, and the plugin runs at once. The file itself stays where it is.

Streamline refuses a package that `streamline-plugin validate` refuses, and an id that starts with `streamline.`.

## Updating and removing

A user updates a plugin by installing a file of a newer version, and goes back by installing an older one. Streamline asks first, and then the new version takes the place of the old one without a restart:

- the windows stay where they are, and the settings and what your plugin stored stay too, also in [its own folder](./rust-sdk.md#folders). Whatever is only in the page or in the memory of the logic is lost
- the old version runs until the new one is loaded. When the new one can't run or crashes at its start, the old one is back at once, and the user reads why
- an update that takes something away from an interface of your plugin is refused, as [own-interfaces.md](own-interfaces.md) says
- after going back, an older version can find what a newer one stored. Let your plugin cope with values it doesn't know

To try a new build of your own plugin you don't need a new version: Streamline also asks to replace a plugin with another file of the same version.

The user removes a plugin in the list of plugins, under **Plugins…** in the Settings menu, or with the button in a window of a plugin that doesn't run. The windows of a removed plugin stay as empty places, and are filled again when the plugin is installed again. The user chooses whether the settings and what the plugin stored are kept for that. Without that the own folder of the plugin is deleted with all that is in it. When that can't be done yet, such as with a file that another program has open, the next start of Streamline does it. What the plugin wrote anywhere else always stays.

## The list of plugins

**Plugins…** in the Settings menu lists the modules of Streamline and the installed plugins, with the name, version and id from your manifest. There the user can:

- turn a plugin off. It stops, and its windows are back when it is turned on again
- hide its windows, while the plugin runs on
- read why it doesn't run, and load it again after a crash
- open its settings, when it has settings and no window
- open [its own folder](./rust-sdk.md#folders) in the file manager. Streamline makes it when it isn't there yet
- remove it

When a plugin without a window crashes or hangs, Streamline shows a message with a button to load it again. One with a window says so in that window, and gets the message too while its windows are hidden.

## What there isn't yet

- signing a package, and putting it in an index
