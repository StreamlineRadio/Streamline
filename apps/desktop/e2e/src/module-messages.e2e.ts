import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { packBackgroundModule } from './module-package.ts';
import { toastsAreInPlace } from './toasts.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const MESSAGES = 'streamline:module-messages@1';
const TOASTS = 'streamline:toasts@1';
/** No more than the tests need: a debug build takes a core about 5 seconds to compile one. */
const MODULES = ['one', 'two'];
const SMALLEST_WINDOW = { width: 320, height: 240 };
const NORMAL_WINDOW = { width: 1280, height: 800 };
const SERVER = { host: '127.0.0.1', port: 18_000, tls: false };
/** What the app says itself when it is asked to. */
const OWN = "Streamline couldn't store the password.";
const TWO_LINES = 'This text is so long that it takes two lines of the message, and no more.';
const LONG =
	'This text is so long that the message has an arrow that opens the rest of it. '.repeat(12);
const WHOLE = 'Show the whole message';

interface Place {
	x: number;
	y: number;
	width: number;
	height: number;
}

/** They are in one stack with what the app says itself, which they never push out of view. */
describe('the messages of modules without a window', () => {
	let app: RunningApp;
	let dataDir: string;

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

	const sayOwn = () =>
		rpc('secret_keep_in_memory', { encoderId: 'main', server: SERVER, password: 'hackme' });

	const closeAll = async () => {
		for (const entry of await app.inspect.call<unknown[]>('store_dump')) {
			if (!isRecord(entry) || !isRecord(entry.state)) continue;
			for (const { id } of (entry.state.open ?? []) as { id: number }[]) {
				if (entry.interface === MESSAGES)
					await rpc('module_message_close', { moduleId: entry.instance, messageId: id });
				if (entry.interface === TOASTS)
					await rpc('toast_close', { toastId: id, actionClicked: false });
			}
		}
	};

	/** What shows, from the top, and where. */
	const shown = () =>
		run<{ text: string; place: Place }[]>(
			`return [...document.querySelectorAll('[data-toast-id]:not([inert]) [role="alert"]')].map((alert) => {
				const { x, y, width, height } = alert.getBoundingClientRect();
				return { text: alert.textContent.replace(/\\s+/g, ' ').trim(), place: { x, y, width, height } };
			});`
		);
	const waiting = () =>
		run<number>(
			`const count = document.querySelector('[data-toast-id] ~ span > [aria-hidden]');
			return count ? Number(count.textContent.replace('+', '')) : 0;`
		);

	/** Waits until these show, from the top, by how each one starts. */
	const shows = async (...starts: string[]) => {
		await waitUntil(`the messages ${starts.join(', ')}`, async () => {
			const texts = (await shown()).map(({ text }) => text);
			return texts.length === starts.length && texts.every((text, i) => text.startsWith(starts[i]));
		});
		await toastsAreInPlace(app.ui);
	};

	/** Everything around the messages: the windows, the menu bar and the status bar. */
	const surroundings = () =>
		run<Place[]>(
			`return [...document.querySelectorAll('[data-window-id], [role="menubar"], [data-slot="status-bar"]')].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			});`
		);
	const bottomOfWindow = () =>
		run<number>(
			`return document.querySelector('[data-slot="status-bar"]').getBoundingClientRect().top;`
		);

	/** Where something is in the message that has this text. */
	const placeIn = (text: string, selector: string) =>
		run<Place>(
			`const toast = [...document.querySelectorAll('[data-toast-id]:not([inert])')]
				.find((candidate) => candidate.textContent.includes(arguments[0]));
			const { x, y, width, height } = toast.querySelector(arguments[1]).getBoundingClientRect();
			return { x, y, width, height };`,
			text,
			selector
		);
	const button = (text: string, label: string) => placeIn(text, `[aria-label="${label}"]`);
	const middle = ({ x, y, width, height }: Place) => ({ x: x + width / 2, y: y + height / 2 });
	const pointAway = () => app.ui.movePointer({ x: 100, y: 200 });

	const resize = async ({ width, height }: { width: number; height: number }) => {
		await app.ui.resizeWindow(width, height);
		await waitUntil('the size of the window', () =>
			run<boolean>('return innerWidth === arguments[0];', width)
		);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await rpc('encoder_save', {
				encoder: {
					name: 'Main',
					encoderId: 'main',
					bitrateKbps: 128,
					sampleRate: 48_000,
					channels: 2,
					...SERVER,
					mount: '/live',
					username: null,
					publicListing: false,
					streamName: null,
					description: null,
					genre: null,
					url: null
				}
			});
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
		await closeAll();
		await shows();
	});

	after(async () => {
		await app?.stop();
		if (dataDir) await rm(dataDir, { recursive: true, force: true });
	});

	it('are among those of the app, the newest on top, and nothing around them moves', async () => {
		const around = await surroundings();
		await sayOwn();
		await warn('one', 'The first one.');
		await sayOwn();
		await warn('two', 'The second one.');

		await shows('Module two: The second one.', OWN, 'Module one: The first one.', OWN);

		const places = (await shown()).map(({ place }) => place);
		const lefts = new Set(places.map(({ x, width }) => x + width));
		assert.equal(lefts.size, 1, 'they end at the same place');
		assert.deepEqual(await surroundings(), around);
	});

	it('show the id of the module at its name, by pointer and by keyboard, in the smallest window too', async (test) => {
		const tooltip = () =>
			run<{ text: string; place: Place } | null>(
				`const tooltip = [...document.querySelectorAll('[data-toast-id] [role="tooltip"]')]
					.find((candidate) => candidate.checkVisibility({ visibilityProperty: true }));
				if (!tooltip) return null;
				const { x, y, width, height } = tooltip.getBoundingClientRect();
				return { text: tooltip.textContent.trim(), place: { x, y, width, height } };`
			);
		await resize(SMALLEST_WINDOW);
		test.after(() => resize(NORMAL_WINDOW));
		await warn('one', TWO_LINES);
		await shows('Module one:');
		const before = await shown();
		assert.equal(await tooltip(), null);

		await app.ui.withPointerAt(middle(await placeIn(TWO_LINES, '[aria-describedby]')), async () => {
			const { text, place } = (await waitUntil('the id', tooltip))!;
			assert.equal(text, 'test.one');
			assert.ok(place.x >= 0 && place.y >= 0, `${JSON.stringify(place)} is in the window`);
			assert.ok(place.y + place.height <= before[0].place.y, 'it covers nothing of the message');
			assert.deepEqual(await shown(), before);
		});
		await pointAway();
		await waitUntil('the id to go', async () => (await tooltip()) === null);

		await run(`document.querySelector('[data-testid="menu-settings"]').focus(); return null;`);
		await waitUntil('the name to have the focus', async () => {
			await app.ui.press(KEYS.tab);
			return run<boolean>(
				`return document.activeElement.matches('[data-toast-id] [aria-describedby]');`
			);
		});
		// It only shows while the system gives the window the focus, which it doesn't here.
		assert.equal(
			await run<string>(
				`return document.getElementById(document.activeElement.getAttribute('aria-describedby')).textContent.trim();`
			),
			'test.one'
		);
	});

	it('keep every button in its place while the pointer is on one', async () => {
		await warn('one', 'The one below.');
		await warn('two', 'The one that the user closes.');
		await shows('Module two:', 'Module one:');
		const cross = await button('The one that the user closes.', 'Dismiss');

		await app.ui.withPointerAt(middle(cross), async () => {
			await warn('two', 'A later one.');
			await sayOwn();
			await waitUntil('both to wait', async () => (await waiting()) === 2);
			assert.deepEqual(await button('The one that the user closes.', 'Dismiss'), cross);

			await app.ui.clickAt(middle(cross));
			await waitUntil('the right message to close', async () => {
				const texts = (await shown()).map(({ text }) => text);
				return texts.length === 3 && !texts.some((text) => text.includes('the user closes'));
			});
		});

		await pointAway();
		await shows(OWN, 'Module two: A later one.', 'Module one: The one below.');
	});

	it('leave those of the app in view, and are in view themselves, in any window', async (test) => {
		test.after(() => resize(NORMAL_WINDOW));
		for (const module of MODULES)
			for (const number of [1, 2, 3, 4]) await warn(module, `${TWO_LINES} ${number}`);
		await shows(...['two', 'two', 'two', 'one', 'one', 'one'].map((name) => `Module ${name}:`));
		assert.equal(await waiting(), 2);

		await resize(SMALLEST_WINDOW);
		await shows('Module two:');
		assert.equal(await waiting(), 7);
		await sayOwn();
		await shows(OWN);
		assert.equal(await waiting(), 8);

		await resize({ width: 800, height: 480 });
		await waitUntil('more room', async () => (await shown()).length > 1);
		await toastsAreInPlace(app.ui);
		const all = await shown();
		assert.ok(all[0].text.startsWith(OWN));
		assert.equal(all.length + (await waiting()), 9);
		const bottom = await bottomOfWindow();
		for (const { text, place } of all)
			assert.ok(place.y + place.height <= bottom, `${text} at ${JSON.stringify(place)}`);
	});

	it('open a long one in the room that is left, where the keyboard scrolls it', async () => {
		await sayOwn();
		await warn('one', LONG);
		await warn('two', LONG);
		await shows('Module two:', 'Module one:', OWN);
		const arrow = await button(LONG, WHOLE);

		await app.ui.clickAt(middle(arrow));
		await waitUntil('the whole message', () =>
			run<boolean>(`return !!document.querySelector('[data-toast-id] [tabindex="0"]');`)
		);
		await toastsAreInPlace(app.ui);

		assert.deepEqual(await button(LONG, WHOLE), arrow, 'the arrow is still under the pointer');
		const opened = await shown();
		assert.deepEqual(
			opened.map(({ text }) => text.slice(0, 10)),
			['Module two', 'Module one', OWN.slice(0, 10)]
		);
		const last = opened[2].place;
		assert.ok(last.y + last.height <= (await bottomOfWindow()), 'that of the app is in view');

		await run(`document.querySelector('[data-toast-id] [tabindex="0"]').focus(); return null;`);
		await app.ui.press(KEYS.end);
		await waitUntil('the end of the text', () =>
			run<boolean>(
				`const { scrollTop, scrollHeight, clientHeight } = document.activeElement;
				return scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1;`
			)
		);
	});

	it('still come when there have been many', async () => {
		for (let number = 0; number < 40; number++) {
			await warn(MODULES[number % MODULES.length], `Number ${number}.`);
			await closeAll();
		}

		await warn('one', 'The last one.');
		await shows('Module one: The last one.');
	});

	it('go when the module crashes, which the app then says', async () => {
		await warn('one', 'Something is wrong.');
		await warn('two', 'This one stays.');
		await shows('Module two:', 'Module one:');

		await act('one', 'panic', 'as asked').catch(() => {});

		await shows('The plugin', 'Module two: This one stays.');
	});
});
