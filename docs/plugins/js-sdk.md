# A web UI with the SDK

`@streamline/components` is the package to write the web UI of a plugin with. It has the types of `mount`, `hostApi` and the [interfaces of the app](./interfaces.md), and the Svelte components that Streamline itself is made of. In your window they look the same, in the colors of the user.

You can also do without it. [The web UI of a module](./ui.md) says what Streamline expects, and a plain `index.js` without a build step is enough for that. That page also has the whole `hostApi`.

[`streamline-plugin new`](./getting-started.md) makes a plugin with a window that uses this package. `sdk/examples/hello-window` is an example with more of the components. It shows the decks with their level, plays and pauses them, has a dialog to go to a position, and asks before it takes a song out.

## Getting it

The package isn't on npm yet, so it comes from a clone of Streamline. [Making a plugin](./getting-started.md#getting-it) says how to get that ready. A new plugin has the path of your clone in `ui/package.json`:

```json
"@streamline/components": "link:/home/alice/Streamline/sdk/js/components"
```

## Building

[`streamline-plugin pack`](./getting-started.md#building-and-packing) builds the window and makes the package.

For the window alone, run `pnpm build` in `ui/`. That gives `ui/dist/`, with `index.js` and the files of `ui/public/`, such as the [texts](./ui.md#languages) in `ui/public/messages/`. `pnpm check` checks the types.

The hello-window is 270 KB. Nearly all of that is Svelte, the icon library and the styles, so a larger window doesn't grow much from there.

## The module

This is the whole `ui/src/index.ts`:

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

And `ui/src/style.css`:

```css
@import 'tailwindcss' source('.');
@import '@streamline/components/styles.css';
```

Streamline loads `index.js` and no CSS file, so the styles go in the script. `?inline` does that for `style.css`, and `emitCss: false` in `ui/vite.config.ts` does it for a `<style>` in a component. `attachDebugInfo: 'none'` in there keeps the paths of your files out of the script.

The components are made with [Tailwind 4](https://tailwindcss.com). `styles.css` has the icons and the form fields, and tells Tailwind which classes the components use. `source('.')` lets it look for your own classes in `ui/src/` only. You can use Tailwind in your own components too, with the [colors of Streamline](./ui.md#colors): `bg-primary-900` or `text-danger-300`. They change along with the theme.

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

Build both files in `ui/vite.config.ts`:

```ts
lib: { entry: { index: 'src/index.ts', settings: 'src/settings.ts' }, formats: ['es'] }
```

What they share goes in a third file, which they load themselves. `hostApi` is a `SettingsHostApi` there. `followState` works with it, and `LevelMeter` doesn't.

## A page in a dialog

[A dialog with a page of your own](./ui.md#a-dialog-with-a-page-of-your-own) takes a `dialog.js` in the same way. Its `mount` has the type `MountDialog`, and its `hostApi` is a `DialogHostApi`. In `ui/vite.config.ts`, add `dialog: 'src/dialog.ts'` to the `entry`.

For a question you need no page. The hello-window has one: it asks before it takes a song out of a deck.

## Following others

`followState` keeps the state of every instance with an interface, so you don't have to put the messages of `hostApi.state.subscribe` together yourself.

```ts
import { followState, type DeckState } from '@streamline/components';

let decks = $state.raw<ReadonlyMap<string, Partial<DeckState>>>();

onMount(() => followState(hostApi, 'streamline:deck@1', (states) => (decks = states)));
```

You get a map with the state of each instance by its id, at the start and after every change. It is a new map each time, so use `$state.raw`. The live fields are in it too, so it can come 30 times a second.

Any field can be missing, as in a deck that couldn't start. That's why it is a `Partial`.

This has the song of one deck [follow that of another](./interfaces.md#planning-on-a-frame) without a gap:

```ts
const DECK = 'streamline:deck@1';
let planned: { frame: number; plan: Promise<number> } | undefined;

followState(hostApi, DECK, (decks) => {
	const frame = decks.get('deck-1')?.endsAt ?? undefined;
	if (frame === planned?.frame) return;
	void planned?.plan.then((plan) => hostApi.rpc('deck-2', DECK, 'cancelPlan', { plan }));
	planned =
		frame === undefined
			? undefined
			: { frame, plan: hostApi.rpc('deck-2', DECK, 'playAt', { frame }) };
});
```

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

A function of your own that takes the name of an interface is generic. Give its parameter the type `KnownName<Name>`, and pass `<Name>` on. With a parameter of the type `Name` it doesn't compile.

```ts
import {
	followState,
	type HostApi,
	type InterfaceName,
	type KnownName
} from '@streamline/components';

function followCount<Name extends InterfaceName>(
	hostApi: HostApi,
	interfaceName: KnownName<Name>,
	show: (count: number) => void
) {
	return followState<Name>(hostApi, interfaceName, (states) => show(states.size));
}

followCount(hostApi, 'streamline:deck@1', (count) => (deckCount = count));
```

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

## Testing your window

`fakeHostApi` from `@streamline/components/testing` gives your window a `hostApi` without Streamline. You set the state, you send the events and you see the commands. It has the types of the real one, so a wrong name or field is an error in `pnpm check`.

As in Streamline, what you set or send reaches your window after the call, as a copy. So wait with `await tick()` before you look, also right after `render`.

Add the test packages in `ui/`:

```bash
pnpm add -D vitest jsdom @testing-library/svelte
```

Then make `ui/vitest.config.ts`:

```ts
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { svelteTesting } from '@testing-library/svelte/vite';
import { defineConfig } from 'vitest/config';

export default defineConfig({
	plugins: [svelte(), svelteTesting()],
	test: { environment: 'jsdom' }
});
```

This is a test of the window that [`streamline-plugin new com.alice.jingles`](./getting-started.md#a-new-plugin) makes, as `ui/src/App.spec.ts`:

```ts
import { fakeHostApi } from '@streamline/components/testing';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { expect, it } from 'vitest';
import messages from '../public/messages/en.json';
import App from './App.svelte';

const COUNTER = 'com.alice:jingles-counter@1';

it('shows the count of the logic and asks for one more', async () => {
	const fake = fakeHostApi({ messages: { en: messages } });
	render(App, { hostApi: fake.hostApi });

	fake.setState('window-1', COUNTER, { count: 2 });
	await tick();
	screen.getByText('Counted to 2');

	await fireEvent.click(screen.getByRole('button', { name: 'Count one more' }));
	expect(fake.commands).toMatchObject([{ instance: 'window-1', command: 'add' }]);
});
```

`pnpm exec vitest run` runs it. `window-1` is the id of your window, unless you give another one.

| On the fake                                       | What it does                                                        |
| ------------------------------------------------- | ------------------------------------------------------------------- |
| `hostApi`                                         | What your window gets                                               |
| `setState(instance, interface, fields)`           | Sets these fields. Your window gets them as it does from Streamline |
| `removeState(instance, interface)`                | The instance is gone                                                |
| `sendEvent(instance, interface, event, payload)`  | Sends an event                                                      |
| `commands`                                        | The commands that your window sent, the first one first             |
| `answer(interface, command, (payload) => answer)` | What a command gives. Throw in there to refuse it                   |
| `toasts`                                          | The [messages](./ui.md#messages) that are open                      |
| `windowName`                                      | The [name](./ui.md#the-name-of-your-window) that your window has    |
| `engineFrame`                                     | What `engine.now()` gives: 0 until you set it. `null` is no engine  |

A command gives `null` until you say otherwise. `fakeHostApi` also takes `instanceId`, `language`, `messages`, `theme` and `liveFields`:

```ts
const fake = fakeHostApi({
	language: 'nl',
	messages: { en, nl },
	theme: { '--color-primary-900': '#111827' },
	liveFields: { 'com.alice:playlist@1': ['position'] }
});
```

[Live fields](./ui.md#state), such as the `position` of a deck, reach your window in messages of their own. The fake knows those of the app. Name those of an interface of a plugin in `liveFields`.

A question of `hostApi.ask` is cancelled. To say yes, use `vi.spyOn(fake.hostApi, 'ask').mockResolvedValue(true)`. A dialog closes at once, and there are no songs to drag, no meters and no covers. There are no other windows either, so `setFirstFree` always takes the first name. The fake is for a window, not for a [part of the settings dialog](#a-part-of-the-settings-dialog) or a [page in a dialog](#a-page-in-a-dialog).

`sdk/examples/hello-window` and `sdk/examples/now-playing` have such a test.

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

- a level for each encoder (#343). They all send the master, which has one
- dragging songs between a window that popped out and another one. [Within Streamline](./ui.md#dragging-songs) you can
