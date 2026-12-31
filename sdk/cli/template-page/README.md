# My plugin

A plugin for [Streamline](https://github.com/StreamlineRadio/Streamline).

## Building

You need [Node](https://nodejs.org) and [pnpm](https://pnpm.io) 11 or later.

```bash
streamline-plugin pack
```

That makes the `.slplugin` file in `dist/`.

## Where things are

- `manifest.toml` says what the plugin is: its id, name, version and author.
- `ui/` is the window, in Svelte. `pnpm check` in that folder checks the types.
- `ui/public/messages/en.json` has the texts. For another language, copy it to a file such as `nl.json` and translate what is in it.

There is no logic: everything happens in the window.

`ui/package.json` takes the toolkit from the copy of Streamline on this computer. Someone else who builds the plugin has to change that path.

The [guides](https://github.com/StreamlineRadio/Streamline/tree/main/docs/plugins) tell what a plugin can do.

## Licence

There is no licence in here yet, so choose one before you share the plugin.
