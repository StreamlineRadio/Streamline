import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { packBackgroundModule } from './module-package.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const MESSAGES = 'streamline:module-messages@1';
const COLUMN = '[role="region"][aria-label="Messages from modules"]';
/** No more than the tests need: a debug build takes a core about 5 seconds to compile one. */
const MODULES = ['one', 'two', 'three'];
/** Two cards fit in here. */
const SMALL_WINDOW = { width: 800, height: 560 };
const NORMAL_WINDOW = { width: 1280, height: 800 };
const TWO_LINES = 'This text is so long that it takes two lines of the card, and not one more.';
const LONG = 'This text is so long that the card has an arrow that opens the rest of it. '.repeat(
	4
);

interface Place {
	x: number;
	y: number;
	width: number;
	height: number;
}

/** The cards with the messages of modules that have no window. A new one or a closed one moves nothing that the user aims at. */
describe('the messages of modules without a window', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object) => app.inspect.call<T>('rpc', { command, args });

	const act = (module: string, what: string, text: string) =>
		rpc<string>('module_rpc', {
			windowId: `test.${module}`,
			instanceId: `test.${module}`,
			interface: 'test:background@1',
			method: 'act',
			payload: { what, text }
		});

	/** Has the module show a warning. That fails for a moment when it has shown too many at once. */
	const warn = (module: string, text: string) =>
		waitUntil(`the warning of ${module}`, async () => {
			await act(module, 'warn the user', text);
			return true;
		});

	/** What the host has open, by the module. A warning stays open for 15 seconds. */
	const open = async () => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		return entries.flatMap((entry) => {
			if (!isRecord(entry) || entry.interface !== MESSAGES || !isRecord(entry.state)) return [];
			const messages = entry.state.open as { id: number; text: string }[];
			return messages.map(({ id, text }) => ({ module: String(entry.instance), id, text }));
		});
	};

	const close = async (module: string) => {
		for (const message of await open())
			if (message.module === `test.${module}`)
				await rpc('module_message_close', { moduleId: message.module, messageId: message.id });
	};

	/** Where the cards that show are, by the name of the module. */
	const cards = () =>
		run<Record<string, Place>>(
			`return Object.fromEntries([...document.querySelectorAll(arguments[0] + ' [role="group"]:not([inert])')].map((card) => {
				const { x, y, width, height } = card.getBoundingClientRect();
				return [card.querySelector('[title]').title.replace('test.', ''), { x, y, width, height }];
			}));`,
			COLUMN
		);

	/** Shows a message, once it is in its card and nothing slides anymore. */
	const show = async (module: string, text: string) => {
		await warn(module, text);
		await waitUntil(`the message of ${module}`, async () => module in (await cards()));
		await rest();
	};

	const rest = () =>
		waitUntil('the cards to rest', () =>
			run<boolean>(
				`return document.querySelector(arguments[0]).getAnimations({ subtree: true })
					.every((animation) => String(animation.animationName).includes('toast-countdown'));`,
				COLUMN
			)
		);

	const cardsAre = (what: string, ...modules: string[]) =>
		waitUntil(what, async () => {
			const shown = Object.keys(await cards()).sort();
			return JSON.stringify(shown) === JSON.stringify(modules.sort());
		});

	/** Everything around the cards: the windows, the menu bar and the parts of the status bar. */
	const surroundings = () =>
		run<Place[]>(
			`return [...document.querySelectorAll('[data-window-id], [role="menubar"], [data-slot="status-bar"]')].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			});`
		);

	/** The button in the message of the module that says `text`. */
	const button = (text: string, label: string) =>
		run<Place>(
			`const toast = [...document.querySelectorAll(arguments[0] + ' [role="alert"]')]
				.find((candidate) => candidate.textContent.includes(arguments[1]));
			const { x, y, width, height } = toast.querySelector('[aria-label="' + arguments[2] + '"]').getBoundingClientRect();
			return { x, y, width, height };`,
			COLUMN,
			text,
			label
		);

	const middle = ({ x, y, width, height }: Place) => ({ x: x + width / 2, y: y + height / 2 });
	const pointAway = () => app.ui.movePointer({ x: 300, y: 300 });

	before(
		async () => {
			const dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			for (const module of MODULES) {
				const file = path.join(dataDir, `${module}.slplugin`);
				await writeFile(file, packBackgroundModule(`test.${module}`, `Module ${module}`));
				await app.inspect.call('load_module', { path: file });
				await waitUntil(
					`module ${module}`,
					() => act(module, 'instance id', ''),
					COMPILE_TIMEOUT_MS
				);
			}
		},
		{ timeout: 240_000 }
	);

	afterEach(async () => {
		await pointAway();
		for (const module of MODULES) await close(module);
		await cardsAre('no cards');
	});

	after(() => app?.stop());

	it('puts the card of a module that comes later on top, and nothing else moves', async () => {
		const around = await surroundings();
		await show('one', 'The first one.');
		const alone = await cards();

		await show('two', TWO_LINES);

		const both = await cards();
		assert.deepEqual(both.one, alone.one);
		assert.ok(both.two.y + both.two.height < both.one.y, 'it is above the first one');
		assert.deepEqual(await surroundings(), around);
	});

	it('keeps every button in its place while the pointer is on a card', async () => {
		await show('one', 'The one below.');
		await show('two', 'The one that the user closes.');
		const placed = await cards();
		const cross = await button('The one that the user closes.', 'Dismiss');
		await app.ui.withPointerAt(middle(cross), async () => {
			await close('one');
			await cardsAre('the card below to close', 'two');
			await warn('two', TWO_LINES);
			await show('three', 'Another one on top.');

			assert.deepEqual((await cards()).two, placed.two);
			assert.deepEqual(await button('The one that the user closes.', 'Dismiss'), cross);

			await app.ui.clickAt(middle(cross));
			await waitUntil('the right message to close', async () => {
				const texts = (await open()).map(({ text }) => text);
				return !texts.includes('The one that the user closes.') && texts.includes(TWO_LINES);
			});
			const held = await cards();
			assert.deepEqual(held.two, placed.two);
		});

		await pointAway();
		await waitUntil('the column to close up', async () => {
			const { two } = await cards();
			return two.y + two.height === placed.one.y + placed.one.height;
		});
		await button(TWO_LINES, 'Dismiss');
	});

	it('keeps the arrow of a long message under the pointer when it opens', async () => {
		await show('one', 'The one below.');
		await show('two', LONG);
		const placed = await cards();
		const arrow = await button(LONG, 'Show the whole message');

		await app.ui.clickAt(middle(arrow));
		await waitUntil(
			'the whole message',
			async () => (await cards()).two.height > placed.two.height
		);

		assert.deepEqual(await button(LONG, 'Show the whole message'), arrow);
		assert.deepEqual((await cards()).one, placed.one);
	});

	it('stays in the window when more modules say something than fit', async (test) => {
		const { width, height } = SMALL_WINDOW;
		await app.ui.resizeWindow(width, height);
		test.after(() => app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height));
		await waitUntil('the small window', () => run<boolean>(`return innerHeight <= ${height};`));
		const menuBar = await run<number>(
			`return document.querySelector('[role="menubar"]').getBoundingClientRect().bottom;`
		);
		const waiting = () =>
			run<{ count: number; top: number } | null>(
				`const label = [...document.querySelectorAll(arguments[0] + ' p')].find((text) => text.textContent.includes('More modules'));
				return label ? { count: Number(label.textContent.match(/\\d+/)[0]), top: label.getBoundingClientRect().top } : null;`,
				COLUMN
			);
		for (const module of MODULES)
			for (const number of [1, 2, 3]) await warn(module, `${TWO_LINES} ${number}`);
		await waitUntil('the count of the others', async () => (await waiting()) !== null);
		await rest();

		const shown = await cards();
		const names = Object.keys(shown);
		const label = await waiting();
		assert.equal(names.length + (label?.count ?? 0), MODULES.length);
		assert.ok(names.length > 1, `only ${names.length} fit`);
		for (const place of [...Object.values(shown).map(({ y }) => y), label?.top ?? 0])
			assert.ok(place > menuBar, `${place} is over the menu bar`);

		await close(names[0]);
		await waitUntil('the next module', async () => {
			const now = Object.keys(await cards());
			return now.length === names.length && !now.includes(names[0]);
		});
	});

	it('still shows messages when there have been many', async () => {
		for (let number = 0; number < 40; number++) {
			const module = MODULES[number % MODULES.length];
			await warn(module, `Number ${number}.`);
			await close(module);
		}

		await show('one', 'The last one.');
	});

	it('is below the warning of the status bar', async () => {
		await show('one', TWO_LINES);
		const source = new URL('../../../../sdk/js/components/src/StatusBar.svelte', import.meta.url);
		const classes = readFileSync(source, 'utf8').match(
			/role="tooltip"\s+id=\S+\s+class="([^"]+)"/
		)?.[1];
		assert.ok(classes, 'the status bar has a tooltip');

		// The app has nothing to warn of here. The pointer goes through the tooltip, which would hide it from elementFromPoint.
		const top = await run<string>(
			`const tooltip = document.createElement('div');
			tooltip.className = arguments[0];
			tooltip.style.cssText = 'visibility: visible; pointer-events: auto';
			tooltip.textContent = 'warning '.repeat(60);
			document.querySelector('[data-slot="warning"]').append(tooltip);
			const card = document.querySelector(arguments[1] + ' [role="group"]').getBoundingClientRect();
			const over = tooltip.getBoundingClientRect();
			const x = (Math.max(card.left, over.left) + Math.min(card.right, over.right)) / 2;
			const y = (Math.max(card.top, over.top) + Math.min(card.bottom, over.bottom)) / 2;
			const overlap = x > over.left && x < over.right && y > over.top && y < over.bottom;
			const isOnTop = document.elementFromPoint(x, y) === tooltip;
			tooltip.remove();
			return !overlap ? 'they are apart' : isOnTop ? 'the warning' : 'the card';`,
			classes,
			COLUMN
		);
		assert.equal(top, 'the warning');
	});
});
