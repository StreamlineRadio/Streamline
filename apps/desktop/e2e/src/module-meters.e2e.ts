import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { decodePng } from './ink.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packModule } from './module-package.ts';
import { toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const DECK_INTERFACE = 'streamline:deck@1';
const MASTER_INTERFACE = 'streamline:master@1';
const METERS = 'com.example.meters';
/** The same page, in a module that may read nothing. */
const DENIED = 'com.example.denied';
const TITLE_BAR = 16;

interface Rect {
	x: number;
	y: number;
	width: number;
	height: number;
}
type Color = [red: number, green: number, blue: number];

const WINDOW: Color = [36, 55, 65];
const TRACK: Color = [40, 65, 76];
const MENU: Color = [1, 2, 250];

/** Where `modules/meters.ts` has them, in its page. */
const DECK_METER: Rect = { x: 20, y: 20, width: 21, height: 160 };
const MASTER_METER: Rect = { x: 80, y: 30, width: 160, height: 21 };

const moduleWindow = (id: string, moduleId: string, x: number, y: number, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: moduleId === 'streamline.deck' ? 480 : 320,
	height: moduleId === 'streamline.deck' ? 208 : 260,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

const isLike = (color: Color, expected: Color) =>
	color.every((part, channel) => Math.abs(part - expected[channel]) <= 3);
/** The bar is green up to -12 dB, about where the tone is. */
const isGreen = ([red, green, blue]: Color) => green > red + 20 && green > blue + 10;

describe('the meters of a module', () => {
	let app: RunningApp;
	let dataDir: string;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const inWindow = (windowId: string, part: string) => `[data-window-id="${windowId}"] ${part}`;

	const rectOf = (selector: string) =>
		run<Rect>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);

	const tell = (windowId: string, message: object) =>
		run(
			`document.querySelector(arguments[0]).contentWindow.postMessage(arguments[1], '*');
			return null;`,
			inWindow(windowId, 'iframe'),
			message
		);

	/** The place of a part of the page of a module, in the window of the system. */
	const inPage = async (windowId: string, { x, y }: { x: number; y: number }) => {
		const frame = await rectOf(inWindow(windowId, 'iframe'));
		return { x: frame.x + x, y: frame.y + y };
	};

	/** The colour on the canvas itself, and nothing where that is empty. */
	const onCanvas = async (at: { x: number; y: number }) => {
		const [red, green, blue, alpha] = await run<[number, number, number, number]>(
			`const canvas = document.querySelector('canvas[aria-hidden]');
			const { x, y, width } = canvas.getBoundingClientRect();
			const scale = canvas.width / width;
			const pixel = canvas
				.getContext('2d')
				.getImageData((arguments[0] - x) * scale, (arguments[1] - y) * scale, 1, 1);
			return [...pixel.data];`,
			at.x,
			at.y
		);
		return alpha === 0 ? undefined : ([red, green, blue] satisfies Color);
	};

	/** The colours that the user sees. */
	const onScreen = async (...places: { x: number; y: number }[]) => {
		const { width: pageWidth } = await rectOf('body');
		const { pixels, width, channels } = decodePng(await app.ui.screenshot('body'));
		const scale = width / pageWidth;
		return places.map(({ x, y }): Color => {
			const start = (Math.floor(y * scale) * width + Math.floor(x * scale)) * channels;
			return [pixels[start], pixels[start + 1], pixels[start + 2]];
		});
	};

	const middleOfDeckMeter = (windowId: string) =>
		inPage(windowId, { x: DECK_METER.x + 5, y: DECK_METER.y + DECK_METER.height / 2 + 0.5 });

	const showsLevel = async (at: { x: number; y: number }) => {
		const color = await onCanvas(at);
		return color !== undefined && isGreen(color);
	};

	const layOut = async (...instances: ReturnType<typeof moduleWindow>[]) => {
		await app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: { id: 'e2e', name: 'E2E', isActive: true, createdAt: 0, updatedAt: 0, instances }
			}
		});
		await app.ui.reload();
		await run(
			`window.heard = {};
			window.addEventListener('message', ({ source, data }) => {
				for (const frame of document.querySelectorAll('iframe')) {
					if (frame.contentWindow !== source || !data?.shown) continue;
					window.heard[frame.closest('[data-window-id]').dataset.windowId] = data.shown;
				}
			});
			return null;`
		);
		const pages = instances.filter(({ moduleId }) => moduleId !== 'streamline.deck').length;
		await waitUntil(
			'the pages of the modules',
			async () => (await run<number>('return Object.keys(window.heard).length;')) === pages,
			COMPILE_TIMEOUT_MS
		);
	};

	const refusalsOf = (windowId: string) =>
		run<string[]>('return window.heard[arguments[0]]?.refusals ?? [];', windowId);
	const pressesIn = (windowId: string) =>
		run<number>('return window.heard[arguments[0]].presses;', windowId);

	const deck = moduleWindow('deck-1', 'streamline.deck', 20, 20, 1);
	const first = moduleWindow('meters-1', METERS, 520, 20, 2);
	const second = moduleWindow('meters-2', METERS, 860, 20, 3);

	const playTone = async () => {
		const place = await rectOf(inWindow('deck-1', '[data-testid="deck-duration"]'));
		await app.inspect.call('drop_files', {
			paths: [path.join(dataDir, 'tone.wav')],
			at: { x: place.x + place.width / 2, y: place.y + place.height / 2, shift: false }
		});
		const play = inWindow('deck-1', 'button[title="Play"]:enabled');
		await waitUntil('the song', () =>
			run<boolean>('return !!document.querySelector(arguments[0]);', play)
		);
		await app.ui.click(play);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-module-meters-'));
			await writeFile(path.join(dataDir, 'tone.wav'), toneWav(120));
			const ui = { 'index.js': moduleScript('meters') };
			const packages = {
				[METERS]: packModule(METERS, ui, { controls: [DECK_INTERFACE, MASTER_INTERFACE] }),
				[DENIED]: packModule(DENIED, ui)
			};
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			for (const [moduleId, packed] of Object.entries(packages)) {
				const packageFile = path.join(dataDir, `${moduleId}.slplugin`);
				await writeFile(packageFile, packed);
				await app.inspect.call('load_module', { path: packageFile });
			}
			await layOut(deck, first, second);
			await playTone();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('show the level of a deck and of the master, on one canvas behind the page', async () => {
		const deckMeter = await middleOfDeckMeter('meters-1');
		await waitUntil('the level of the deck', () => showsLevel(deckMeter));
		const master = await inPage('meters-1', { x: MASTER_METER.x + 80.5, y: MASTER_METER.y + 5 });
		await waitUntil('the level of the master', () => showsLevel(master));

		assert.equal(
			await run<number>(`return document.querySelectorAll('canvas[aria-hidden]').length;`),
			1
		);
		const top = await inPage('meters-1', { x: DECK_METER.x + 5, y: DECK_METER.y + 8.5 });
		const beside = await inPage('meters-1', { x: DECK_METER.x + 30, y: DECK_METER.y + 50 });
		assert.equal(await onCanvas(beside), undefined, 'nothing is drawn beside the meter');
		const [inBar, aboveBar, besideMeter] = await onScreen(deckMeter, top, beside);
		assert.ok(isGreen(inBar), `the user sees the bar and not ${inBar}`);
		assert.ok(isLike(aboveBar, TRACK), `the bar ends somewhere, and is not ${aboveBar} at the top`);
		assert.ok(isLike(besideMeter, WINDOW), `the window is still there, and not ${besideMeter}`);
		assert.deepEqual(await refusalsOf('meters-1'), []);
	});

	it('are behind what the module shows over them', async () => {
		const at = await middleOfDeckMeter('meters-1');
		await tell('meters-1', { menu: true });
		await waitUntil('the menu', async () => isLike((await onScreen(at))[0], MENU));
		assert.ok(await showsLevel(at), 'the meter goes on behind it');

		await tell('meters-1', { menu: false });
		await waitUntil('the meter', async () => isGreen((await onScreen(at))[0]));
	});

	it('are drawn 30 times a second at most', async () => {
		await run(
			`const { getContext } = HTMLCanvasElement.prototype;
			window.draws = 0;
			HTMLCanvasElement.prototype.getContext = function (...args) {
				window.draws++;
				return getContext.apply(this, args);
			};
			return null;`
		);
		const draws = () => run<[number, number]>('return [window.draws, performance.now()];');
		const [drawsBefore, startedAt] = await draws();
		await sleep(3000);
		const [drawsAfter, endedAt] = await draws();

		const perSecond = ((drawsAfter - drawsBefore) / (endedAt - startedAt)) * 1000;
		assert.ok(perSecond > 10 && perSecond <= 31, `${perSecond} times a second`);
	});

	it('follow their place in the page, also halfway out of a list', async () => {
		const at = await middleOfDeckMeter('meters-2');
		await waitUntil('the level', () => showsLevel(at));
		await tell('meters-2', { moveTo: 45 });
		await waitUntil('the meter at its new place', () => showsLevel({ x: at.x + 25, y: at.y }));
		assert.equal(await onCanvas(at), undefined);
		await tell('meters-2', { moveTo: DECK_METER.x });

		const inMaster = (y: number) => inPage('meters-2', { x: MASTER_METER.x + 40.5, y });
		// The list starts at 20, and the meter is now from 10 to 31.
		await tell('meters-2', { scrollTo: 20 });
		await waitUntil('the scrolled meter', async () => !(await onCanvas(await inMaster(36))));
		assert.ok(await showsLevel(await inMaster(26)));
		assert.equal(
			await onCanvas(await inMaster(16)),
			undefined,
			'nothing over the edge of the list'
		);

		await tell('meters-2', { scrollTo: 100 });
		await waitUntil('no meter', async () => !(await onCanvas(await inMaster(26))));
		await tell('meters-2', { scrollTo: 0 });
		await waitUntil('the meter again', async () => showsLevel(await inMaster(35)));
	});

	it('are drawn in the pixels of a display with another scale', async () => {
		const changeScale = (scale: number) =>
			run(
				`Object.defineProperty(window, 'devicePixelRatio', { value: arguments[0], configurable: true });
				window.dispatchEvent(new Event('resize'));
				return null;`,
				scale
			);
		const pixelsPerPixel = () =>
			run<number>(
				`const canvas = document.querySelector('canvas[aria-hidden]');
				return canvas.width / canvas.getBoundingClientRect().width;`
			);

		await changeScale(1.5);
		await waitUntil('the other scale', async () => (await pixelsPerPixel()) === 1.5);
		const at = await middleOfDeckMeter('meters-1');
		await waitUntil('the level', () => showsLevel(at));
		assert.equal(await onCanvas({ x: at.x + 20, y: at.y }), undefined);
		assert.ok(isGreen((await onScreen(at))[0]));

		await changeScale(1);
		await waitUntil('the scale of before', async () => (await pixelsPerPixel()) === 1);
	});

	it('stay in their own window when that lies over another one', async () => {
		const titleBar = async (windowId: string) => {
			const { x, y } = await rectOf(`[data-window-id="${windowId}"]`);
			return { x: x + 60, y: y + TITLE_BAR };
		};
		const behind = await middleOfDeckMeter('meters-1');
		const from = await titleBar('meters-2');
		// The deck meter of the second window is over an empty part of the first one, and the other
		// way around.
		await app.ui.drag(from, { x: from.x - 240, y: from.y + 60 });
		const inFront = await middleOfDeckMeter('meters-2');

		await waitUntil('the meter of the window in front', () => showsLevel(inFront));
		const [front, back] = await onScreen(inFront, behind);
		assert.ok(isGreen(front), `the hole goes through both windows, to ${front}`);
		assert.ok(isGreen(back), `the meter beside the window in front still shows, and not ${back}`);

		const pressesBehind = await pressesIn('meters-1');
		await app.ui.clickAt(inFront);
		await waitUntil('the press', async () => (await pressesIn('meters-2')) === 1);
		assert.equal(await pressesIn('meters-1'), pressesBehind, 'the hole lets no press through');

		const now = await titleBar('meters-2');
		await app.ui.drag(now, { x: now.x - 100, y: now.y + 30 });
		const covered = await middleOfDeckMeter('meters-1');
		await waitUntil('the window over the meter', async () =>
			isLike((await onScreen(covered))[0], WINDOW)
		);

		await app.ui.clickAt(await titleBar('meters-1'));
		await waitUntil('the meter in front again', async () => isGreen((await onScreen(covered))[0]));
	});

	it('show through a window with two others over it, that have a meter at the same place', async () => {
		const both = ['meters-1', 'meters-2'];
		await layOut(deck, ...both.map((id, i) => moduleWindow(id, METERS, 20, 20, i + 2)));
		const at = await middleOfDeckMeter('meters-2');
		await waitUntil('the level', () => showsLevel(at));

		await waitUntil('the meter', async () => isGreen((await onScreen(at))[0]));
	});

	it('are refused to a module that may not read the level', async () => {
		await layOut(deck, first, moduleWindow('denied-1', DENIED, 860, 20, 3));
		await waitUntil('both refusals', async () => (await refusalsOf('denied-1')).length === 2);

		assert.deepEqual(await refusalsOf('denied-1'), ['denied', 'denied']);
		const deckMeter = await middleOfDeckMeter('meters-1');
		await waitUntil('those of the other module', () => showsLevel(deckMeter));
		assert.equal(await onCanvas(await middleOfDeckMeter('denied-1')), undefined);
	});

	it('of a hostile page stay in its window, and are 32 at most', async () => {
		await layOut(deck, first, second);
		await tell('meters-2', {
			flood: { instance: 'deck-1', interface: DECK_INTERFACE }
		});
		await waitUntil(
			'the refusals',
			async () => (await refusalsOf('meters-2')).length === 100 - (32 - 2)
		);
		assert.ok((await refusalsOf('meters-2')).every((kind) => kind === 'busy'));

		const frame = await rectOf(inWindow('meters-2', 'iframe'));
		const outside = [
			{ x: frame.x - 2, y: frame.y + 100 },
			{ x: frame.x + frame.width + 2, y: frame.y + 100 },
			{ x: frame.x + 100, y: frame.y - 2 },
			{ x: frame.x + 100, y: frame.y + frame.height + 2 }
		];
		for (const place of outside) assert.equal(await onCanvas(place), undefined);
		const deckMeter = await middleOfDeckMeter('meters-1');
		await waitUntil('the other module', () => showsLevel(deckMeter));
	});

	it('work in a window that popped out', async () => {
		const [mainWindow] = await app.ui.windows();
		await app.inspect.call('pop_out_module', { instanceId: 'meters-2', moduleId: METERS });
		const ownWindow = await waitUntil('its window', async () =>
			(await app.ui.windows()).find((handle) => handle !== mainWindow)
		);
		await app.ui.switchToWindow(ownWindow);
		const at = await waitUntil('its page', async () => {
			const isShown = await run<boolean>(
				`return !!document.querySelector('iframe:not(.invisible)');`
			);
			return isShown && middleOfDeckMeter('meters-2');
		});

		await waitUntil('its meter', async () => isGreen((await onScreen(at))[0]));
		await app.ui.switchToWindow(mainWindow);
	});

	it('go when the module takes them away, and when it crashes', async () => {
		await layOut(deck, first, second);
		const ofFirst = await middleOfDeckMeter('meters-1');
		const ofSecond = await middleOfDeckMeter('meters-2');
		await waitUntil('both', async () => (await showsLevel(ofFirst)) && showsLevel(ofSecond));

		await tell('meters-1', { hideDeck: true });
		await waitUntil('the first to go', async () => !(await onCanvas(ofFirst)));
		assert.ok(isLike((await onScreen(ofFirst))[0], WINDOW), 'and its hole');

		await app.inspect.call('crash_module', { windowId: 'meters-2' });
		await waitUntil('the second to go', async () => !(await onCanvas(ofSecond)));
		assert.ok(isLike((await onScreen(ofSecond))[0], WINDOW), 'and its hole');
	});
});
