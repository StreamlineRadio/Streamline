# The web UI of a module

A module with a window has a web UI in `ui/` of its package. It starts at `ui/index.js`, an ES module that exports `mount`.

```js
export function mount(element, hostApi) {
	const button = document.createElement('button');
	button.textContent = 'Play';
	button.onclick = () => hostApi.rpc('deck-1', 'streamline:deck@1', 'play');
	element.append(button);
}
```

Streamline calls `mount` once for every window of your module. `element` is an empty element that fills the window. The window says that it is loading until `mount` is done, so you can return a promise. When `index.js` has no `mount`, or `mount` throws, the window says that the module can't be loaded, and the reason is in the console.

Every window has a page of its own, in a frame without access to the app or the network ([ADR 0005](../adr/0005-module-ui-isolation.md)). `hostApi` is the only way out. It works the same in Streamline and in a window that popped out. When your module stops, its page goes away at once and there is no call to clean up. When it starts again, it gets a new page and a new `mount`.

The types are in `sdk/js/components/src/host-api.ts`.

## Your own instance

`hostApi.instanceId` is the instance behind the window. It is the target of a command for your own logic, and the source of your own state. For most modules it is the id of the window. All windows of a singleton have the same instance.

## Commands

```js
await hostApi.rpc('deck-1', 'streamline:deck@1', 'seek', { seconds: 30 });
```

`rpc(instanceId, interface, command, payload)` sends a command to an instance and gives its answer. The names of the command and its arguments are in camelCase. The payload is an object, and you can leave it out. An answer without a value is `null`.

You can always send commands to your own instance. For another one your manifest has to require the interface with `access = "control"`. [Interfaces of the app](./interfaces.md) has the commands of the app.

Commands to one instance are done one at a time, in the order in which you sent them. A command to another instance doesn't wait for those. A command that you sent may still be done after your window closes.

When a command is refused, the promise rejects with a `HostError`. Its `kind` says why:

| `kind`             | When                                                                            |
| ------------------ | ------------------------------------------------------------------------------- |
| `unknownInterface` | There is no such interface                                                      |
| `unknownVersion`   | The interface is there, but not with this major version                         |
| `unknownCommand`   | The interface has no such command                                               |
| `wrongPayload`     | The payload doesn't fit the command. `message` says what is wrong               |
| `tooLarge`         | The payload or the answer is larger than 1 MiB                                  |
| `denied`           | Your manifest doesn't require control over the interface                        |
| `unavailable`      | The instance isn't there or doesn't run                                         |
| `unsupported`      | The other module has an older version of the interface, without this command    |
| `busy`             | Too many commands wait, for the other module or in this window. Try again later |
| `circular`         | The other module waits for yours                                                |
| `failed`           | The other module refused. `reason` is what it said                              |

A later version of the host API can have more kinds, also within the same major version. Treat a `kind` that you don't know as `failed`. Every error has a `message`, but only `failed` itself has a `reason`.

## State

```js
const decks = new Map();
const stop = hostApi.state.subscribe(['streamline:deck@1'], (message) => {
	if (message.kind === 'snapshot') {
		decks.clear();
		for (const { instance, state } of message.entries) decks.set(instance, state);
	} else if (message.kind === 'patch' || message.kind === 'live') {
		decks.set(message.instance, { ...decks.get(message.instance), ...message.changes });
	} else if (message.kind === 'removed') {
		decks.delete(message.instance);
	}
});
```

`state.subscribe(interfaces, listener)` follows every instance with one of these interfaces. It returns the function that stops it. Your manifest has to require each interface, with `read` or `control`. For an interface that your module implements itself you get your own instance without that.

- `snapshot` has all state there is, in `entries`. It comes first. It can also come later, when your window fell behind. It takes the place of everything you had, and you may have missed events.
- `patch` has the fields that changed, in `changes`. A new instance starts with one, which may be empty.
- `live` has the latest value of live fields, such as the position of a deck. It comes 30 times a second at most, and the values in between are skipped.
- `removed` says that the instance is gone.
- `event` has the name in `event` and the rest in `payload`.

All of them but `snapshot` have the `instance` and the `interface` that they are about.

A later version of the host API can have more kinds, also within the same major version. Ignore a message with a `kind` that you don't know. So end with a check for the last kind that you use, like the example does, and not with an `else` for everything that is left.

The next messages wait until your listener returns. A listener that takes long only slows down its own subscription. When it throws, the error goes to the console and the rest goes on. A subscription that is refused, for example because the manifest doesn't require the interface, says so in the console.

## Messages

```js
const close = hostApi.showToast({ kind: 'warning', text: 'There are no more jingles.' });
```

The message shows in the top third of the window that you call it from. `kind` is `info`, `success`, `warning` or `error`. The text shows as it is, never as HTML, so give it in the language of the user. `showToast` returns the function that closes the message again.

- `info` and `success` close after 8 seconds, `warning` and `error` after 15.
- With `lasting: true` a message stays until you close it. Use that for a problem, and close it once the problem is over. The user can hide it. It is then an icon in the title bar of the window, or at the bottom right of a window that popped out.
- The same text twice is one message, which starts its time again.
- Messages that don't fit wait behind a "+N".

## Cover art

```js
const cover = await hostApi.coverArt(song.id, 64);
if (cover) image.src = URL.createObjectURL(cover);
```

`coverArt(songId, size)` gives the cover of a song as a `Blob` with a JPEG. The size is 64 or 256, the most pixels that it is wide and high. It gives `null` when there is no cover. Streamline doesn't read the covers of songs yet, so for now that is always the case.

Call `URL.revokeObjectURL` when you no longer show it.

## Limits

These count per window.

| What                                 | At most              | After that                                                        |
| ------------------------------------ | -------------------- | ----------------------------------------------------------------- |
| Commands without an answer           | 16                   | `busy`                                                            |
| Covers without an answer             | 200                  | `busy`                                                            |
| Subscriptions                        | 16                   | The new one is refused, with `busy` in the console                |
| Messages that are open               | 20                   | The oldest one closes. One with `lasting` closes after all others |
| Text of a message                    | 1000 characters      | The rest is cut off                                               |
| Payload or answer of a command       | 1 MiB                | `tooLarge`                                                        |
| State that waits for a slow listener | 256 changes, or 4 MB | You get a new `snapshot`                                          |
