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

[The SDK](./js-sdk.md) has the types of all this, and the components that Streamline itself is made of.

## Your own instance

`hostApi.instanceId` is the instance behind the window. It is the target of a command for your own logic, and the source of your own state. For most modules it is the id of the window. All windows of a singleton have the same instance.

## Colors

Your page has the colors of Streamline as CSS variables, from before `mount` is called. The page itself has no background, so you see that of the window.

```css
.song {
	color: var(--color-primary-100);
	border-bottom: 1px solid var(--color-primary-700);
}
.song:hover {
	background: var(--color-primary-800);
}
```

There are six colors: `primary`, `secondary`, `success`, `danger`, `warning` and `info`. Each has the shades 50, 100, 200 and so on up to 900, and 950. So `--color-danger-500` is one of them.

Streamline itself uses them like this:

| Variable                | For                                         |
| ----------------------- | ------------------------------------------- |
| `--color-primary-900`   | The background of a window                  |
| `--color-primary-800`   | A title bar or a button, on that background |
| `--color-primary-700`   | Borders                                     |
| `--color-primary-100`   | Text. Your page starts with it              |
| `--color-primary-300`   | Text that matters less                      |
| `--color-secondary-500` | What is selected or has the focus           |

`success`, `warning` and `danger` are for what goes well, needs attention or went wrong. Text in these colors has the shade 300.

Only the dark theme is there now. When Streamline gets another one, the variables get other values while your page is open. So use the variables themselves and no copies of their values. A script can read one with `getComputedStyle(document.documentElement).getPropertyValue('--color-primary-100')`.

If you build your CSS with Tailwind 4, take the theme from [the SDK](./js-sdk.md). With `theme(reference)` you get classes such as `bg-primary-900`, and they use the variables of your page.

```css
@import 'tailwindcss';
@import '@streamline/components/theme.css' theme(reference);
```

## Languages

Your texts go in one JSON file per language, in `ui/messages/`. That is all it takes. This is `ui/messages/en.json`:

```json
{
	"play": "Play",
	"added": "{count} jingles added to {folder}"
}
```

And `ui/messages/nl.json`:

```json
{
	"play": "Afspelen",
	"added": "{count} jingles toegevoegd aan {folder}"
}
```

```js
button.textContent = hostApi.text('play');
line.textContent = hostApi.text('added', { count: 3, folder: 'Intro' });
```

`text(key, values)` gives the text in the language of Streamline. A `{name}` in it becomes the value with that name. A `{name}` without a value stays as it is.

You need `en.json`. The other languages are optional. The name of a file is the language as it is in [the manifest](./manifest.md), such as `nl` or `pt-BR`. Streamline itself is in English and Dutch now, so it only uses `en.json` and `nl.json`. When you have no file for exactly the language of Streamline, your module is in English. So `nl-BE.json` is not used for `nl`. A text that is missing in a language is in English too, and when `en.json` doesn't have it either you get the key. An empty text (`"play": ""`) counts as missing.

A file that is broken, or larger than 1 MiB, counts as missing. Your module still loads, and the console says what is wrong with the file. What isn't a text in a file is skipped. The logic of your module [refuses a few files](./rust-sdk.md#languages) that the page can still use.

Show a text with `textContent`, as above. It is not HTML, and a value can be the title of a song with a `<` in it.

`hostApi.language` is the language of Streamline, such as `nl`, also when you have no file for it. Use it for numbers and dates:

```js
new Intl.NumberFormat(hostApi.language).format(1234.5);
```

If you have a library of your own for translations, give it `hostApi.language` and leave `ui/messages/` out.

The language is that of the computer, and it stays the same until the user closes Streamline. There is no way to pick another one in Streamline yet.

The logic of your module has the same language and the same texts. [In Rust](./rust-sdk.md#languages) that is `streamline_sdk::text`.

## Commands

```js
await hostApi.rpc('deck-1', 'streamline:deck@1', 'seek', { seconds: 30 });
```

`rpc(instanceId, interface, command, payload)` sends a command to an instance and gives its answer. The names of the command and its arguments are in camelCase. The payload is an object, and you can leave it out. An answer without a value is `null`.

You can always send commands to your own instance. For another one your manifest has to require the interface with `access = "control"`. For `readList` and `findSongs` of the Library, `read` is enough. [Interfaces of the app](./interfaces.md) has the commands of the app. In TypeScript, [the SDK](./js-sdk.md#the-types-of-the-interfaces) has their types, and those of the state and the events.

Commands to one instance are done one at a time, in the order in which you sent them. A command to another instance doesn't wait for those. A command that you sent may still be done after your window closes.

When a command is refused, the promise rejects with a `HostError`. Its `kind` says why:

| `kind`             | When                                                                            |
| ------------------ | ------------------------------------------------------------------------------- |
| `unknownInterface` | There is no such interface                                                      |
| `unknownVersion`   | The interface is there, but not with this major version                         |
| `unknownCommand`   | The interface has no such command                                               |
| `wrongPayload`     | The payload doesn't fit the command. `message` says what is wrong               |
| `tooLarge`         | The payload or the answer is larger than 1 MiB                                  |
| `denied`           | Your manifest doesn't give the access that the command needs                    |
| `unavailable`      | The instance isn't there or doesn't run                                         |
| `unsupported`      | The other module has an older version of the interface, without this command    |
| `busy`             | Too many commands wait, for the other module or in this window. Try again later |
| `circular`         | The other module waits for yours                                                |
| `failed`           | The other module refused, or its answer got lost. `reason` says which           |

A later version of the host API can have more kinds, also within the same major version. Treat a `kind` that you don't know as `failed`. Every error has a `message`, but only `failed` itself has a `reason`.

An answer can get lost when a module hangs and the app has to step in. Every command that has no answer 5 seconds later then fails, also one that is still busy. It may have been done, or be done later, so check the state before you send it again. The app never sends a command twice.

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

## The frame of the audio engine

```js
const frame = await hostApi.engine.now();
```

Every sound goes through the audio engine, and it counts the frames: 48,000 a second. `engine.now()` gives the first one that it hasn't made yet. With that you can have a deck play or stop in exactly the frame that you say. [Planning on a frame](./interfaces.md#planning-on-a-frame) tells how.

It is a whole number that only goes up, and it stays exact for thousands of years. It starts at 0 with Streamline, so don't save it for the next time. When Streamline runs without an audio engine, or is closing, it rejects with a `HostError` of the kind `unavailable`.

The answer is a few milliseconds old when you get it. To show where a song is, use the `position` in the state of its deck.

## The name of your window

The title of a window has [two parts](./manifest.md#the-title-of-a-window), such as "Player: Headphones". The first one is in the manifest. Your page can give the second one:

```js
await hostApi.windowName.set(device.name);
```

It shows until the user gives the window a name of their own, and it is back once they empty that. Call it again whenever the name changes. An empty text takes it off, and then the window has the `windowName` of the manifest again.

`setFirstFree` gives the window the first name that no other window of your module in the layout has:

```js
const letter = await hostApi.windowName.setFirstFree(['A', 'B', 'C', 'D']);
```

It gives the name, or `null` when the others have them all. A window that has one of them already keeps it, so you can do this in `mount`.

Give the name in [the language of the user](#languages). It is shown on one line, as text. Over 100 characters it is cut off, and characters that nobody sees are left out.

A window gets 10 names at once, and one more every second after that. When you `set` more, only the last one waits, and the window has it within a second or so. `setFirstFree` doesn't wait. It rejects with a `HostError` of the kind `busy`, and a name that waited is gone then.

Use this when your module has no logic, or when only the page knows the name. [Logic](./rust-sdk.md#the-name-of-your-window) can do the same. Streamline keeps the last name that either of them gave. In a singleton the logic names all windows and the page only its own, which wins there.

## Messages

```js
const close = hostApi.showToast({ kind: 'warning', text: 'There are no more jingles.' });
```

The message shows in the top third of the window that you call it from. `kind` is `info`, `success`, `warning` or `error`. The text shows as it is, never as HTML, so give it in [the language of the user](#languages). `showToast` returns the function that closes the message again.

- `info` and `success` close after 8 seconds, `warning` and `error` after 15.
- With `lasting: true` a message stays until you close it. Use that for a problem, and close it once the problem is over. The user can hide it. It is then an icon in the title bar of the window, or at the bottom right of a window that popped out.
- The same text twice is one message, which starts its time again.
- Messages that don't fit wait behind a "+N".

## Dialogs

A dialog that you draw yourself, such as the `Modal` of [the SDK](./js-sdk.md), stays inside your frame. For a dialog with more room, or one that blocks your whole window, ask Streamline. That one is in front of all windows. Only your own window waits for it, and the user can go on in the others.

### A question

```js
const isSure = await hostApi.ask({
	title: 'Delete',
	text: 'Delete "Intro"?',
	confirm: 'Delete',
	cancel: 'Keep',
	destructive: true
});
if (isSure) deleteSong();
```

It gives `true` for the button `confirm`. It gives `false` for `cancel`, the X and Escape. The button `cancel` has the focus. `destructive` makes the other one red. Use it when something goes away.

The texts show as they are, never as HTML, so give them in [the language of the user](#languages). Only `text` can have line breaks. The first part of [the title of your window](./manifest.md#the-title-of-a-window) is always in front of the title, and you can leave the title out.

Streamline leaves out characters that nobody sees, such as those that turn the direction of the text. A song title can have them. When nothing is left of a text, `ask` rejects with `wrongPayload`.

### A dialog with a page of your own

```js
const answer = await hostApi.openDialog({
	title: 'Rename',
	width: 320,
	height: 84,
	value: { name: 'Intro' }
});
if (answer) rename(answer.name);
```

Streamline makes the dialog, with the title and the X. What is in it comes from `ui/dialog.js`, which exports `mount` like `index.js` does:

```js
export function mount(element, hostApi) {
	const { dialog } = hostApi;
	const form = document.createElement('form');
	const input = document.createElement('input');
	input.autofocus = true;
	input.value = dialog.value.name;
	input.oninput = () => dialog.setUnsaved(true);
	form.append(input);
	form.onsubmit = (event) => {
		event.preventDefault();
		dialog.close({ name: input.value });
	};
	element.append(form);
}
```

- `dialog.value` is the `value` of `openDialog`. There is one `dialog.js` for all your dialogs, so with more than one, say in there which one it is.
- `dialog.close(answer)` closes the dialog, and `openDialog` gives that answer. When the user closes it, `openDialog` gives `undefined`.
- `dialog.setUnsaved(true)` says that the user would lose something. Streamline then asks before the X or Escape closes the dialog. `dialog.close` never asks.

The value and the answer go as JSON. `width` and `height` are those of your page in pixels, from 160 to 900 and from 40 to 600. They stay the same while the dialog is open. In a small window the dialog is smaller, and what doesn't fit scrolls.

It is a page like the one in your window, in a frame of its own with the same limits. `hostApi` also has `instanceId`, `language`, `text`, `rpc` and `state` there. It has no messages, covers, songs or meters, and it opens no dialogs.

The control with `autofocus` gets the keyboard, or else the first field or button. On Linux you see that once the user presses a key. When that key is Enter and the control is a button, it doesn't press the button yet.

A dialog that comes within 2 seconds after the user pressed `confirm` in a question doesn't get the keyboard. The user goes into it with Tab or the mouse. The same goes for a user who has gone to another window by the time your page is there.

The X always closes the dialog. Escape does too, unless your page uses it.

### When it doesn't open

`ask` and `openDialog` reject with a `HostError`:

- `busy`: your window has a dialog already, or one that waits. That can be its settings.
- `denied`: the user works in another window.
- `wrongPayload`: a text is empty. `message` says which one.
- `tooLarge`: the value is too large.

So open a dialog when the user does something in your window. For something that happens by itself, use a [message](#messages).

After the user closes a dialog of yours, the next one waits for 2 seconds. When the page closes it, the next one opens a second after that one opened. It opens at once when the user has pressed `confirm`, or presses in your window with the mouse. It doesn't open when the user has gone to another window by then.

The dialog closes when your module stops or its window closes. There is no answer then, because your page is gone too.

## Cover art

```js
const cover = await hostApi.coverArt(song.id, 64);
if (cover) image.src = URL.createObjectURL(cover);
```

`coverArt(songId, size)` gives the cover of a song as a `Blob` with a JPEG. The size is 64 or 256, the most pixels that it is wide and high. It gives `null` when there is no cover. Streamline doesn't read the covers of songs yet, so for now that is always the case.

Call `URL.revokeObjectURL` when you no longer show it.

## Dragging songs

The user can drag songs from one window to another: from the Library to a deck or to your window, and from your window to a deck or to another module. For both ways your manifest has to require the library:

```toml
[[requires]]
interface = "streamline:library@1"
access = "read"
```

`read` is enough for the drag, and to look up the titles of the songs with `findSongs`.

This lets the user drag songs out of a list:

```js
const stop = hostApi.dragSongs(list, (pressed) => {
	const row = pressed.closest('[data-song-id]');
	return row ? [row.dataset.songId] : [];
});
```

`dragSongs(element, songsAt)` follows the pointer from where the user presses in `element`. After 4 pixels it calls `songsAt` with the element that was pressed. Return the ids of the songs that go along, in their order. Without any there is no drag, and a press in a text field never starts one. Streamline does the rest: a deck shows that it takes the songs, Escape cancels, and the click at the end of a drag doesn't get to your list. A deck loads the first song only.

And this takes the songs that the user drops on your window:

```js
const stop = hostApi.takeSongs((drag) => {
	if (drag.kind === 'over') showLineAt(drag.y);
	else if (drag.kind === 'left') hideLine();
	else if (drag.kind === 'dropped') {
		if (drag.fromHere) moveSongs(drag.songIds, drag.y);
		else addSongs(drag.songIds, drag.y);
	}
});
```

- `over` says where the songs are over your window. It comes again when the pointer moves.
- `left` says that they are no longer over it. It also comes right before `dropped`, so hiding your mark in one place is enough.
- `dropped` has the ids in `songIds`. Before the drop you don't know which songs they are. The same song can be in it twice.

Ignore a `kind` that you don't know, like the example does. A later version of the host API can have more.

`x` and `y` are in your page, like `clientX` and `clientY` of an event. `shift` and `copy` say what the user holds. On a deck Shift means "play this now". `copy` is Ctrl, or Option on a Mac. In the Library that adds the songs where they land and leaves them where they were too. Do the same if that makes sense for your list.

A drag out of your window that ends in your window comes to `takeSongs` as well, so you can let the user change the order with it. `over` and `dropped` then have `fromHere: true`, which Streamline sets. For songs from the Library or from another window of your module it is `false`. Go by that, and not by what you remember of your last drag: you don't hear that the user cancelled it, and the next drop can have the same song from the Library.

Both return the function that stops it. When Streamline refuses one, the console says why. `denied` means that the manifest doesn't require the library, or that a drag started without the user pressing in your page.

Keep in mind:

- Your mark for `over` should not move anything. Draw it over your list, or keep the room for it free.
- On Windows the user can't drag songs out of your window with a finger or a pen, also not to another place in it. Streamline refuses those drags with `denied`. A mouse works.
- Songs don't go from one window of your system to another. A window that popped out can only drag within itself, and dropping songs outside of it does nothing.
- Don't call `preventDefault` for `pointermove` or `pointerup`, or stop them, in a listener of the window that comes first. Streamline needs them in your page.

## Meters

Streamline draws the meters for you. You say where a meter is, and whose level it shows:

```js
const place = document.createElement('div');
place.style.cssText = 'width: 12px; height: 160px';
element.append(place);

const stop = hostApi.showMeter(place, { instance: 'deck-1', interface: 'streamline:deck@1' });
```

The meter fills the element. It goes up when the element is higher than wide, and otherwise to the right. It follows the element when that moves, scrolls or changes its size. In a list that scrolls, only the part that shows is drawn. `showMeter` returns the function that takes the meter away.

Every interface with a live field `level` has a meter: [a deck](./interfaces.md#streamlinedeck1), [the master](./interfaces.md#streamlinemaster1), or an interface that a plugin brings. Your manifest has to require the interface, and `read` is enough:

```toml
[[requires]]
interface = "streamline:deck@1"
access = "read"
```

An encoder has no level of its own yet. Every encoder sends the master, so show that one: `{ instance: 'master', interface: 'streamline:master@1' }`.

The meters are behind your page:

- What you show over a meter, such as a menu or a dialog, is in front of it.
- Nothing around the element can have a background, and neither can the element itself. You would see that and not the meter. The console warns about it. So put a meter next to a box with a background, and not in it.
- `opacity`, `transform` and round corners of your page do nothing to the meter, except that it is hidden at an opacity of 0. A meter in an element that is turned or scaled fills the box around it.
- While your page scrolls, the meter can be a frame or two behind.

An instance that isn't there shows silence, and the meter starts by itself when the instance comes. When Streamline refuses a meter, the console says why: `denied` when the manifest doesn't require the interface, and `busy` when there are too many.

If you want a meter that looks different, `level` is in the [state](#state) and you can draw it yourself. Don't use a canvas for each one then. From about 8 canvases in a window on, macOS shows all meters in it too late, also those of other modules.

## Your own part of the settings dialog

The settings in [your manifest](./manifest.md#settings) show in a dialog of Streamline, and you do nothing for that. With a `[settingsPage]` in the manifest you also get a part of that dialog to draw yourself. It starts at `ui/settings.js`:

```js
export function mount(element, hostApi) {
	const input = document.createElement('input');
	input.type = 'color';
	element.append(input);

	hostApi.settings.follow((values) => (input.value = values.color));
	input.onchange = () => hostApi.settings.save('color', input.value);
}
```

It is a page like the one in your window, in a frame of its own with the same limits. Streamline calls `mount` each time that the user opens the dialog. The dialog around it is of Streamline: the title, the X, the buttons and the settings in the form.

- `settings.follow(listener)` gives the values of all your settings, by their key. It calls the listener at once, and again after every change, also one in the form. It returns the function that stops it.
- `settings.save(key, value)` saves one, for the same window as the form does. It rejects with `wrongPayload` when the manifest doesn't have the setting or doesn't allow the value. A save that you called before the dialog closed is still done.
- `settings.setUnsaved(true)` says that something isn't saved, such as a wrong entry. Call it with `false` once that is over.

There is no Save button. Save a value as soon as it is right, like the form does. While something isn't saved, Streamline asks the user before it closes the dialog. The user can then close it anyway, and what wasn't saved is lost. "Make this the default" and "Use for all windows" don't go on either, and your part gets the focus.

`hostApi` also has `instanceId`, `language`, `text`, `rpc`, `state` and `engine` here, as in your window. It has no messages, covers, songs or meters. Say what is wrong in the page itself.

Keep in mind:

- The page is as high as the `height` in your manifest, and scrolls when you need more. It is about 510 pixels wide at most, and narrower in a small window.
- Tab goes through your controls and on to the buttons of the dialog.
- Escape closes the dialog. If you have a use for it yourself, such as a menu that is open, call `preventDefault`. The components of [the SDK](./js-sdk.md) do that.
- A dialog that you draw covers your own frame, and nothing outside of it.
- Only call `focus()` while the user works in your part. Streamline takes the focus back when the user is elsewhere, and closes your part when that happens more than 5 times in a second. For now it also takes the focus back from a screen reader that goes into your part without Tab (#881).

## Limits

These count per window. A page in a dialog has its own.

| What                                 | At most              | After that                                                        |
| ------------------------------------ | -------------------- | ----------------------------------------------------------------- |
| Commands without an answer           | 16                   | `busy`                                                            |
| Covers without an answer             | 200                  | `busy`                                                            |
| `engine.now` without an answer       | 16                   | `busy`                                                            |
| Settings that wait to be saved       | 16                   | `busy`                                                            |
| Subscriptions                        | 16                   | The new one is refused, with `busy` in the console                |
| Meters                               | 32                   | The new one is refused, with `busy` in the console                |
| Messages that are open               | 20                   | The oldest one closes. One with `lasting` closes after all others |
| Text of a message                    | 1000 characters      | The rest is cut off                                               |
| Payload or answer of a command       | 1 MiB                | `tooLarge`                                                        |
| Dialogs that are open                | 1                    | `busy`                                                            |
| Value or answer of a dialog          | 64 KiB               | `tooLarge`, which `dialog.close` throws                           |
| Title of a dialog                    | 100 characters       | The rest is cut off                                               |
| Text of a question                   | 1000 characters      | The rest is cut off                                               |
| Button of a question                 | 40 characters        | The rest is cut off                                               |
| Songs in one drag                    | About 29,000         | The drag doesn't start, with `tooLarge` in the console            |
| A file in `ui/messages/`             | 1 MiB                | It counts as missing                                              |
| State that waits for a slow listener | 256 changes, or 4 MB | You get a new `snapshot`                                          |

The interfaces of your meters count as subscriptions, each of them once. The meters together can't cover more pixels than your page has, so one that lies over others may not show.
