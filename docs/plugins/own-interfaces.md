# Interfaces of your own

A plugin can offer something that the app doesn't know, such as a playlist or a light show, and other plugins can use it. You describe the interface in your package. The host then checks everything that goes through it, so the maker of another plugin can rely on your description.

`dev/test-module/playlist` is a plugin that brings an interface, and `dev/test-module/wall` is one of another maker that uses it. The [Rust SDK](./rust-sdk.md#commands-and-state-of-your-own) makes a trait of the description.

## The name

An interface is called `<maker>:<name>@<major>`, such as `com.alice:playlist@1`. The maker is the id of your plugin without its last part. The plugin `com.alice.jingles` can bring `com.alice:playlist@1`, and `com.bob.jingles` can't.

So the name says who the interface is from, as far as the id of the plugin says that. Names that start with `streamline` belong to the app.

WIT has no dots in names, so write a hyphen there: `com-alice:playlist`. A manifest can't name two interfaces that are the same in WIT, such as `com.alice:playlist@1` and `com-alice:playlist@1`.

## The description

Put one WIT file for each interface in the folder `interfaces/` of the package. The name of the file is free, but it ends in `.wit`. Every interface that your manifest `implements` and that isn't from the app needs a description.

```toml
implements = ["com.alice:playlist@1"]
```

```wit
package com-alice:playlist@1.0.0;

interface types {
	record song {
		title: string,
		played-by: option<string>,
	}
}

interface commands {
	use streamline:host/types@1.0.0.{call-error};
	use types.{song};

	add-song: func(song: song) -> result<u32, call-error>;
}

interface client {
	use streamline:host/types@1.0.0.{call-error};
	use types.{song};

	add-song: func(instance: string, song: song) -> result<u32, call-error>;
}

interface state {
	use types.{song};

	record fields {
		songs: list<song>,
	}

	record live-fields {
		position: f64,
	}

	variant events {
		song-added(song),
		cleared,
	}
}
```

- `commands` has the commands. Your logic exports this interface, with the same functions and types. Every command gives a `result` with the `call-error` of the host.
- `state` has what you show and send. `fields` is the state, `live-fields` are values that change all the time, and `events` are the events. A case without a type is an event with `null` as its payload.
- `client` is for the logic of others. It has the same functions, with the id of the instance as the first parameter. The host doesn't read it, but nobody can call you from logic without it.
- Other interfaces, such as `types`, are only there for the types in them.

The file only has interfaces. Keep the `world` that you build your logic with in another file, outside of `interfaces/`: a description with a world is refused.

Always write `streamline:host/types@1.0.0`. The package keeps that version in every 1.x of the host API, so a later app and a later SDK read your description too. Which version of the host API your plugin needs is in `hostApi` of the manifest.

You can leave out what you don't have, but not everything. In JSON, names are in camelCase: `played-by` is `playedBy`. Any field may be `null`, which is also what it is before you show it.

## Using one of another maker

Take the WIT file of the maker and name the interface in your manifest, just like one of the app. [interfaces.md](./interfaces.md#using-one) has how that works.

```toml
[[requires]]
interface = "com.alice:playlist@1"
access = "control"
```

It doesn't matter which plugin of the maker offers it. If none is there, or the one that has it can't run, your plugin isn't started, and its window says which interface is missing. It starts by itself once there is one. When the user turns that plugin off, yours stops again.

## A new version

Within a major version, what was there stays exactly as it was. You may add commands, fields, live fields and events. Everything else needs a new major version: `com-alice:playlist@2.0.0` in the file and `com.alice:playlist@2` in the manifest. That goes for:

- taking away or renaming a command, a field or an event
- another type for a parameter, a result, a field or an event
- something more inside a type, such as a field in a record or a case in an enum, because the logic of others is built for the type as it was
- moving a field to `live-fields` or back

The name of a type doesn't count, and neither does the order of commands, fields and events. The order in a record does.

This rule has two uses:

- An update of your plugin that breaks it is refused. The user can still go back to an older version.
- When two of your plugins bring the same interface, one of the two descriptions has to be the other one with more in it. Both plugins run then. Otherwise the one that was installed first runs, and the window of the other one says why it doesn't. An update counts as installed last. A plugin that can't run itself, because it misses an interface, changes nothing for the others. There is one exception: when a plugin that was installed before both needs an interface that only the later one has, the later one runs.

A plugin can bring version 1 and version 2 at the same time.

## What is checked

The host checks the arguments and the result of every command, every value that you show and the payload of every event. What doesn't fit reaches nobody. You get `wrong-type` for a value and an event, and the sender of a command gets the reason.

## Limits

| What                                                             | At most   |
| ---------------------------------------------------------------- | --------- |
| Descriptions in a package                                        | 16        |
| One description                                                  | 16 KiB    |
| Interfaces in one file, with those that it uses from others      | 16        |
| Types in each other                                              | 32 deep   |
| Types, fields, parameters and cases in all descriptions together | 10,000    |
| A name                                                           | 100 bytes |
| One value, as it is in the memory of a module                    | 1 MiB     |

A type counts again everywhere it is used. Types can only hold plain data, so no resources, streams or futures. Two names next to each other can't differ in only hyphens or capitals.

When a description isn't right the whole package is refused, with the name of the file and what is wrong.
