# A web UI with the SDK

`@streamline/components` is the package to write the web UI of a plugin with. It has the types of `mount`, `hostApi` and the [interfaces of the app](./interfaces.md), and the Svelte components that Streamline itself is made of. In your window they look the same, in the colors of the user.

You can also do without it. [The web UI of a module](./ui.md) says what Streamline expects, and a plain `index.js` without a build step is enough for that. That page also has the whole `hostApi`.

`sdk/examples/hello-window` is a window to start from. It shows the decks with their level, plays and pauses them, and has a dialog to go to a position.

## Getting it

The package isn't on npm yet, so take it from the repository. You need [pnpm](https://pnpm.io) and the Node version in `.nvmrc`.

```bash
git clone https://github.com/StreamlineRadio/Streamline
cd Streamline
pnpm install
pnpm compile
cp -r sdk/examples/hello-window sdk/examples/my-window
```

Give the copy its own `name` in `package.json` and its own `id` in `manifest.toml`, and run `pnpm install` again. `pnpm compile` makes the texts of the components, so repeat it when you update the repository.

The copy can also be outside of the repository. Put the way to your clone in its `package.json` then:

```json
"@streamline/components": "link:../Streamline/sdk/js/components"
```

## Building

```bash
pnpm build
```

That gives `dist/ui/`, with `index.js` and the files of `public/`, such as the [texts](./ui.md#languages) in `public/messages/`.

The hello-window is 270 KB. Nearly all of that is Svelte, the icon library and the styles, so a larger window doesn't grow much from there.

## Packing

Streamline takes a plugin as one file, a `.slplugin`. That is a zip with this in it, without a folder around it:

| In the package  | What it is                                                                   |
| --------------- | ---------------------------------------------------------------------------- |
| `manifest.toml` | [The manifest](./manifest.md), with the id, the name and the settings        |
| `logic.wasm`    | The logic. Every package needs one, also when your plugin does all in its UI |
| `ui/`           | The web UI, as `pnpm build` puts it in `dist/ui/`                            |

For a window that does everything in its UI, this makes an empty `logic.wasm` and packs it all:

```bash
cp manifest.toml dist/
cd dist
printf '\0asm\x0d\0\1\0' > logic.wasm
zip -FS -r ../my-window.slplugin manifest.toml logic.wasm ui
```

You can't install a package yet, see [what there isn't yet](#what-there-isnt-yet).

## The module

This is the whole `src/index.ts`:

```ts
import type { Mount } from '@streamline/components';
import { mount as mountApp } from 'svelte';
import App from './App.svelte';
import styles from './style.css?inline';

export const mount: Mount = (element, hostApi) => {
	document.head.append(Object.assign(document.createElement('style'), { textContent: styles }));
	mountApp(App, { target: element, props: { hostApi } });
};
```

And `src/style.css`:

```css
@import 'tailwindcss';
@import '@streamline/components/styles.css';
```

Streamline loads `index.js` and no CSS file, so the styles go in the script. `?inline` does that for `style.css`, and `emitCss: false` in `vite.config.ts` does it for a `<style>` in a component.

The components are made with [Tailwind 4](https://tailwindcss.com). `styles.css` has the icons and the form fields, and tells Tailwind which classes the components use. You can use Tailwind in your own components too, with the [colors of Streamline](./ui.md#colors): `bg-primary-900` or `text-danger-300`. They change along with the theme.

If you only want the colors, import `@streamline/components/theme.css` with `theme(reference)` in place of `styles.css`.

## A part of the settings dialog

[Your own part of the settings dialog](./ui.md#your-own-part-of-the-settings-dialog) is a second file, `settings.js`. Its `mount` has the type `MountSettings`:

```ts
import type { MountSettings } from '@streamline/components';
import { mount as mountApp } from 'svelte';
import SettingsPage from './SettingsPage.svelte';
import styles from './style.css?inline';

export const mount: MountSettings = (element, hostApi) => {
	document.head.append(Object.assign(document.createElement('style'), { textContent: styles }));
	mountApp(SettingsPage, { target: element, props: { hostApi } });
};
```

Build both files in `vite.config.ts`:

```ts
lib: { entry: { index: 'src/index.ts', settings: 'src/settings.ts' }, formats: ['es'] }
```

What they share goes in a third file, which they load themselves. `hostApi` is a `SettingsHostApi` there. `followState` works with it, and `LevelMeter` doesn't.

## Following others

`followState` keeps the state of every instance with an interface, so you don't have to put the messages of `hostApi.state.subscribe` together yourself.

```ts
import { followState, type DeckState } from '@streamline/components';

let decks = $state.raw<ReadonlyMap<string, Partial<DeckState>>>();

onMount(() => followState(hostApi, 'streamline:deck@1', (states) => (decks = states)));
```

You get a map with the state of each instance by its id, at the start and after every change. It is a new map each time, so use `$state.raw`. The live fields are in it too, so it can come 30 times a second.

Any field can be missing, as in a deck that couldn't start. That's why it is a `Partial`.

For events you still need `hostApi.state.subscribe`:

```ts
hostApi.state.subscribe(['streamline:deck@1'], (message) => {
	if (message.kind === 'event' && message.event === 'loadFailed') {
		console.warn(message.payload.file, message.payload.reason);
	}
});
```

## The types of the interfaces

Name an [interface of the app](./interfaces.md), and TypeScript knows its commands, state and events:

```ts
const { entries } = await hostApi.rpc('library', 'streamline:library@1', 'readList', {
	query: { folderId: 'all-media', text: 'jingle', offset: 0 }
});
await hostApi.rpc(deckId, 'streamline:deck@1', 'load', { song: entries[0].song.id });
```

A command that isn't there, an argument with another name or a field that a deck doesn't have is an error in your editor and in `pnpm check`. That only works when TypeScript sees the name itself, so keep it in a `const` and not in a `string`.

A name such as `streamline:dekc@1`, which the app doesn't have, is an error too. For an interface of a Streamline that is newer than your package, put the name in a variable of the type `string`. It then works without types.

You can import each type by its name, such as `DeckState`, `DeckSong` or `LibraryPage`. `AppInterfaces` has them all.

An interface of another plugin works the same, without types: the fields and the answers are `unknown`. Write down what its maker says about the state, and make that the type of what your function takes. Nothing checks it:

```ts
interface Playlist {
	songs: { title: string }[];
}

let playlists = $state.raw<ReadonlyMap<string, Partial<Playlist>>>();

followState(
	hostApi,
	'com.alice:playlist@1',
	(states: ReadonlyMap<string, Partial<Playlist>>) => (playlists = states)
);
```

## Components

| Component     | What it is                                                                             |
| ------------- | -------------------------------------------------------------------------------------- |
| `IconButton`  | A square button with an icon. Its `title` is the tooltip and what a screen reader says |
| `Modal`       | A dialog over your window. It keeps the focus inside and closes with Escape            |
| `ContextMenu` | A menu at a place in your window, with submenus. A `MenuItem` is one line of it        |
| `LevelMeter`  | A meter for the level of a deck or the master. It fills the element that it is in      |
| `SongRow`     | A row in a list of songs. The user can select it, double-click it and open its menu    |
| `TextField`   | A text or a password, with a label                                                     |
| `NumberField` | A number with a label, and optionally a unit, a minimum and a maximum                  |
| `SelectField` | A choice with a label. Its content is the `<option>` elements                          |

```svelte
<IconButton icon={faPlay} title={hostApi.text('play')} onclick={play} />

{#if isOpen}
	<Modal title={hostApi.text('jump')} onClose={() => (isOpen = false)}>
		<NumberField label={hostApi.text('position')} unit="s" min={0} bind:value={seconds} />
		{#snippet actions()}
			<button onclick={jump}>{hostApi.text('go')}</button>
		{/snippet}
	</Modal>
{/if}
```

A meter of a deck, 12 pixels wide:

```svelte
<div class="h-40 w-3">
	<LevelMeter
		{hostApi}
		instance={deckId}
		interface="streamline:deck@1"
		label={hostApi.text('level')}
	/>
</div>
```

The `label` is what a screen reader says. Streamline draws the meter behind your page, so the elements around it can't have a background. [Meters](./ui.md#meters) has the rest.

Your editor shows the other props. The three fields take an `error`, which shows beside the label without moving anything.

The icons are those of [Font Awesome](https://fontawesome.com/search?o=r&m=free&s=solid), from `@fortawesome/free-solid-svg-icons`. Only the ones that you import end up in your file.

You give the texts yourself. The few that a component has of its own, such as the tooltip on the X of a dialog, are in English and Dutch. They follow the `lang` of your page, which Streamline sets to the language of your [texts](./ui.md#languages). Without files in `ui/messages/` nothing sets it, and they are in the language of Streamline. For a window that is only in English, set it yourself with `document.documentElement.lang = 'en'`.

## Without Svelte

The components need Svelte 5. The types and `followState` don't:

```ts
import { followState, type Mount } from '@streamline/components/host-api';
```

In a plain JavaScript file, this gives you the types in your editor:

```js
/** @type {import('@streamline/components/host-api').Mount} */
export const mount = (element, hostApi) => {};
```

## Later versions

What is on this page keeps its name and its props for a whole major version of the package. More can come.

The types of the interfaces of the app only grow too. A later version can have more commands, fields and events, and a newer Streamline sends those to a page that was built before. So the types ask you to leave room for what you don't know:

- A text that can get more values is a `string`, such as the `reason` of `loadFailed`. Your editor shows the values of today. Always have an answer for another one.
- After a check for every event that you know, `message.event` can still be a `LaterEvent`. Do nothing with that one.
- A new field is no error in code that only reads. If you make a `DeckState` yourself, for example in a test, a later version of the package can ask for one more field.

The components are in your own file. A later Streamline doesn't change them, so your window keeps the look that it was built with. Only the colors follow the theme.

`@streamline/components/internal` is for Streamline itself, and so are the CSS classes of `styles.css` that aren't from Tailwind, such as `form-input`. They can change with any version.

## What there isn't yet

- a command that makes a package (#362)
- installing a package (#266). For now only a debug build of Streamline runs one, with `load_module` of the bridge in `crates/dev-inspect`. `apps/desktop/e2e/src/sdk-example.e2e.ts` does that with the hello-window, and opens windows for it
- a level for each encoder (#343). They all send the master, which has one
- dragging songs between a window that popped out and another one. [Within Streamline](./ui.md#dragging-songs) you can
