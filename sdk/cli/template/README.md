# My plugin

A plugin for [Streamline](https://github.com/StreamlineRadio/Streamline).

## Building

You need Rust with the target `wasm32-wasip2`, [Node](https://nodejs.org), and [pnpm](https://pnpm.io) 11 or later.

```bash
rustup target add wasm32-wasip2
streamline-plugin pack
```

That makes the `.slplugin` file in `dist/`.

## Where things are

- `manifest.toml` says what the plugin is: its id, name, version and author.
- `src/lib.rs` is the logic, in Rust. There is one instance of it for each window.
- `interfaces/counter.wit` describes what the logic does and shows. The window goes by that, and so can other plugins.
- `ui/` is the window, in Svelte. `pnpm check` in that folder checks the types.
- `ui/public/messages/en.json` has the texts. For another language, copy it to a file such as `nl.json` and translate what is in it.

`Cargo.toml` and `ui/package.json` take the toolkits from the copy of Streamline on this computer. Someone else who builds the plugin has to change those two paths.

The [guides](https://github.com/StreamlineRadio/Streamline/tree/main/docs/plugins) tell what a plugin can do.

## Licence

There is no licence in here yet, so choose one before you share the plugin.
