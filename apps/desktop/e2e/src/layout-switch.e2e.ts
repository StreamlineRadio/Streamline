import assert from 'node:assert/strict';
import { mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord, type DevInspect } from './dev-inspect.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { readStats } from './health.ts';
import { describeWithIcecast, mountIsLive } from './icecast.ts';
import { canRunSoundServer, OUTPUT_NAME, SoundServer } from './sound-server.ts';
import { moved, placements } from './status-bar.ts';
import {
	BYTES_PER_SECOND,
	MAX_GAP_MS,
	startStreaming,
	stopStreaming,
	uniqueMount,
	type StreamingRun
} from './stream.ts';
import {
	assertOnlyLateBlocks,
	BREAKS_PER_LATE_BLOCK,
	decodePart,
	measureFade,
	measureTone
} from './tone-breaks.ts';
import { toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';
import { appProcessIds } from './webprocess.ts';

const SHELL_TIMEOUT_MS = 30_000;
const NULL_BACKEND = { STREAMLINE_AUDIO_BACKEND: 'null' };
/** Longer than a test takes: the tone may not end by itself. */
const TONE_SECONDS = 120;
const FADE_SECONDS = 1;
/** A quit that has nothing to wait for takes far less than the fade does on top of it. */
const QUIT_TIMEOUT_MS = 10_000;
const NORMAL_WINDOW = { width: 1280, height: 800 };
const SMALL_WINDOW = { width: 320, height: 240 };

const MENU_BAR = '[role="menubar"]';
const VIEW = '[data-testid="menu-view"]';
const LAYOUT_ITEM = '[data-testid="menu-view-layout"]';
const layoutItem = (id: string) => `[data-testid="menu-view-layout-${id}"]`;
const QUESTION = '[data-modal] [role="dialog"]';

const instance = (id: string, moduleId: string, x: number, height: number, title = id) => ({
	id,
	moduleId,
	title,
	x,
	y: 40,
	width: 420,
	height,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

const layout = (id: string, name: string, isActive: boolean, instances: object[]) => ({
	id,
	name,
	isActive,
	createdAt: 0,
	updatedAt: 0,
	instances
});

const rpc = (inspect: DevInspect, command: string, args: object) =>
	inspect.call('rpc', { command, args });

/** The names of the decks of two layouts. Decks with one name are the same deck. */
interface DeckNames {
	main: string;
	evening: string;
}

const OTHER_DECKS: DeckNames = { main: 'deck-a', evening: 'deck-b' };
const SAME_DECK: DeckNames = { main: 'A', evening: 'A' };

/** What the decks showed in every state of the page, one after the other. */
interface ShownDeck {
	windowId: string;
	/** Of an empty deck there is none. */
	title: string | null;
	seconds: number;
}

/** What a Local Output shows. A title that the app hides, because it doesn't know all of it, is empty. */
interface ShownOutput {
	windowId: string;
	title: string;
	device: string;
	status: string;
	hasVolume: boolean;
}

/** What the windows of `evening` show, in every state of the page that they were in. */
interface Shown {
	texts: string[];
	/** Where the lines with those texts are. */
	places: string[];
}

/** What a test does in the window of an app that has the layouts `main` and `evening`. */
class Page {
	readonly app: RunningApp;

	constructor(app: RunningApp) {
		this.app = app;
	}

	run<T>(script: string, ...args: unknown[]): Promise<T> {
		return this.app.ui.executeScript<T>(script, ...args);
	}

	isThere(selector: string): Promise<boolean> {
		return this.run(`return document.querySelector(arguments[0]) !== null;`, selector);
	}

	/** `main` is the open one, with the deck `deck-a`. */
	async addLayouts(
		names = { main: 'Main', evening: 'Evening' },
		deckNames = OTHER_DECKS
	): Promise<void> {
		const evening = [
			instance('deck-b', 'streamline.deck', 480, 208, deckNames.evening),
			instance('output-b', 'streamline.local-output', 20, 168)
		];
		const main = [
			instance('deck-a', 'streamline.deck', 20, 208, deckNames.main),
			instance('encoders-a', 'streamline.encoders', 480, 260)
		];
		await this.saveLayouts(main, evening, names);
	}

	async saveLayouts(
		main: ReturnType<typeof instance>[],
		evening: ReturnType<typeof instance>[],
		names = { main: 'Main', evening: 'Evening' }
	): Promise<void> {
		const { inspect, ui } = this.app;
		await rpc(inspect, 'layout_save', { layout: layout('evening', names.evening, false, evening) });
		await rpc(inspect, 'layout_save', { layout: layout('main', names.main, true, main) });
		await ui.reload();
		await waitUntil('the windows of main', () => this.shows(main[0].id), SHELL_TIMEOUT_MS);
		await ignoreFocusLossOfTheSystem(this.app);
	}

	shows(windowId: string): Promise<boolean> {
		return this.isThere(`[data-window-id="${windowId}"]`);
	}

	async playTone(deckId: string): Promise<void> {
		const { dataDir, inspect } = this.app;
		const song = path.join(dataDir, 'tone.wav');
		await writeFile(song, toneWav(TONE_SECONDS));
		// The deck only loads a file that was dropped on the app.
		await inspect.call('drop_files', { paths: [song] });
		await rpc(inspect, 'deck_load_file', { deckId, path: song, playNow: true });
		await this.waitForDeck(deckId, true);
	}

	/** The app has no dialog for a recording yet, so its row comes from here. */
	async record(): Promise<void> {
		const { dataDir, inspect } = this.app;
		const database = new DatabaseSync(path.join(dataDir, 'streamline.db'), { timeout: 5_000 });
		try {
			database
				.prepare(
					`INSERT INTO encoder_configs (id, name, type, format, path_template)
					VALUES ('recording', 'Recording', 'file', 'flac', ?)`
				)
				.run(path.join(dataDir, 'show.{format}'));
		} finally {
			database.close();
		}
		await rpc(inspect, 'encoder_start', { encoderId: 'recording', entered: null });
		await this.waitForRecording();
	}

	async waitForRecording(): Promise<void> {
		const state = { instance: 'recording', interface: 'streamline:encoder@1', field: 'state' };
		await this.app.inspect.call('wait_for', { ...state, equals: 'live', timeoutMs: 10_000 });
	}

	async waitForDeck(deckId: string, isPlaying: boolean): Promise<void> {
		const field = { instance: deckId, interface: 'streamline:deck@1', field: 'isPlaying' };
		await this.app.inspect.call('wait_for', { ...field, equals: isPlaying, timeoutMs: 10_000 });
	}

	/** Until the page has its title too. */
	async waitForOutput(windowId: string, status: string): Promise<void> {
		const field = { instance: windowId, interface: 'streamline:local-output@1', field: 'status' };
		await this.app.inspect.call('wait_for', { ...field, equals: status, timeoutMs: 10_000 });
		const isShown = `[data-window-id="${windowId}"] [data-title-text]:not([data-title-pending])`;
		await waitUntil(`the title of ${windowId}`, () => this.isThere(isShown));
	}

	async openLayouts(): Promise<void> {
		await this.app.ui.click(VIEW);
		await waitUntil('the View menu', () => this.isThere(LAYOUT_ITEM));
		await this.app.ui.click(LAYOUT_ITEM);
		await waitUntil('the layouts', () => this.isThere(layoutItem('main')));
	}

	async pick(layoutId: string): Promise<void> {
		await this.openLayouts();
		await this.app.ui.click(layoutItem(layoutId));
		await waitUntil('the menus to close', async () => !(await this.isThere('[role="menu"]')));
	}

	async waitForQuestion(): Promise<string> {
		await waitUntil('the question', () => this.isThere(QUESTION));
		return this.app.ui.text(QUESTION);
	}

	answer(text: string): Promise<null> {
		return this.run(
			`const buttons = [...document.querySelectorAll(arguments[0] + ' button')];
			buttons.find((button) => button.textContent.trim() === arguments[1]).click();
			return null;`,
			QUESTION,
			text
		);
	}

	focusedText(): Promise<string> {
		return this.run(`return document.activeElement.textContent.trim();`);
	}

	/** From here on, every change of the page and not only what is there when a test looks. */
	recordShown(): Promise<null> {
		return this.run(
			`const shown = { texts: new Set(), places: new Set() };
			const record = () => {
				const windows = '[data-window-id="deck-b"], [data-window-id="output-b"]';
				const found = [...document.querySelectorAll(windows)];
				const lines = found.flatMap((moduleWindow) => [
					...moduleWindow.querySelectorAll(
						'[data-testid="deck-title"], [data-testid="local-output-status"], select'
					)
				]);
				for (const element of found) shown.texts.add(element.innerText);
				if (found.length === 0) return;
				shown.places.add(JSON.stringify(lines.map((line) => line.getBoundingClientRect())));
			};
			new MutationObserver(record).observe(document.body, {
				childList: true, characterData: true, subtree: true
			});
			window.shownInEvening = shown;
			return null;`
		);
	}

	/** From here on, every change of the page. */
	recordDecks(): Promise<null> {
		return this.run(
			`const shown = [];
			const record = () => {
				for (const moduleWindow of document.querySelectorAll('[data-window-id^="deck-"]')) {
					const text = (name) =>
						moduleWindow.querySelector('[data-testid="deck-' + name + '"]')?.textContent.trim();
					const [minutes, seconds] = (text('position') ?? '0:0').split(':').map(Number);
					const title = text('title') ?? null;
					const { windowId } = moduleWindow.dataset;
					shown.push({ windowId, title, seconds: minutes * 60 + seconds });
				}
			};
			new MutationObserver(record).observe(document.body, {
				childList: true, characterData: true, subtree: true
			});
			window.shownDecks = shown;
			return null;`
		);
	}

	shownDecks(): Promise<ShownDeck[]> {
		return this.run(`return window.shownDecks.splice(0);`);
	}

	/** From here on, every other thing that the Local Outputs show, one after the other. */
	recordOutputs(): Promise<null> {
		return this.run(
			`const shown = [];
			const record = () => {
				for (const moduleWindow of document.querySelectorAll('[data-window-id^="output-"]')) {
					const find = (selector) => moduleWindow.querySelector(selector);
					const title = find('[data-title-text]');
					const isPending = title.dataset.titlePending !== undefined;
					const output = {
						windowId: moduleWindow.dataset.windowId,
						title: isPending ? '' : title.textContent.trim(),
						device: find('select').selectedOptions[0]?.textContent.trim() ?? '',
						status: find('[data-testid="local-output-status"]').textContent.trim(),
						hasVolume: !find('input[type="range"]').disabled
					};
					if (JSON.stringify(output) !== JSON.stringify(shown.at(-1))) shown.push(output);
				}
			};
			record();
			new MutationObserver(record).observe(document.body, {
				attributes: true, childList: true, characterData: true, subtree: true
			});
			window.shownOutputs = shown;
			return null;`
		);
	}

	shownOutputs(): Promise<ShownOutput[]> {
		return this.run(`return window.shownOutputs;`);
	}

	shownInEvening(): Promise<Shown> {
		return this.run(
			`const { texts, places } = window.shownInEvening;
			return { texts: [...texts], places: [...places] };`
		);
	}

	/** The host sends no state until the page has acknowledged the last one, so this holds that back. */
	async holdStatesBack(): Promise<void> {
		await this.run(
			`const send = window.fetch;
			const states = { isHeld: false, taken: 0 };
			const released = new Promise((resolve) => (states.release = resolve));
			window.fetch = async (request, options) => {
				if (String(request).endsWith('/store_ack')) {
					if (states.isHeld) states.taken += 1;
					states.isHeld = true;
					await released;
				}
				return send(request, options);
			};
			window.heldStates = states;
			return null;`
		);
		await waitUntil('the last state', () => this.run(`return window.heldStates.isHeld;`));
	}

	async releaseStates(): Promise<void> {
		await this.run(`window.heldStates.release(); return null;`);
		await waitUntil('the next state', () => this.run(`return window.heldStates.taken > 0;`));
	}

	/** The bar and the meter of a deck move for a moment when a tone starts. */
	async waitUntilSteady(): Promise<void> {
		let last = '';
		await waitUntil('the deck to be steady', async () => {
			const previous = last;
			last = JSON.stringify(await this.places());
			return last === previous;
		});
	}

	/** Of the menu bar, the status bar, and every window and everything in it. */
	places(within = 'body'): Promise<number[][]> {
		return this.run(
			`return [...document.querySelectorAll(arguments[0] + ' *:not(option)')]
				.filter((element) => !element.closest('[role="menu"], [data-modal]'))
				.filter((element) => !element.parentElement.closest('[data-slot="warning"]'))
				.map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [x, y, width, height];
				});`,
			within
		);
	}
}

const startWithLayouts = async (
	environment: Record<string, string> = {},
	dataDir?: string,
	names?: { main: string; evening: string }
): Promise<Page> => {
	const app = await startApp({ environment: { ...NULL_BACKEND, ...environment }, dataDir });
	try {
		await waitUntil(
			'the menu bar',
			() => app.ui.executeScript<boolean>(`return document.querySelector('${VIEW}') !== null;`),
			SHELL_TIMEOUT_MS
		);
		const page = new Page(app);
		await page.addLayouts(names);
		return page;
	} catch (err) {
		await app.stop();
		throw err;
	}
};

/** Waits until the listener has heard more. Gives where that ends in the stream. */
const hear = async ({ listener }: StreamingRun, seconds: number): Promise<number> => {
	const bytes = listener.bytes + seconds * BYTES_PER_SECOND;
	await waitUntil('the stream to go on', async () => listener.bytes >= bytes, 20_000);
	assert.equal(listener.hasEnded, false, 'Icecast hung up on the listener');
	return listener.bytes;
};

const lateBlocks = async ({ probe }: StreamingRun) =>
	Number((await readStats(probe)).engine.lateBlocks);

await describeWithIcecast('another layout on air', (icecast) => {
	const mount = uniqueMount('layout');
	let streamingRun: StreamingRun;
	let page: Page;

	before(
		async () => {
			streamingRun = await startStreaming(icecast, mount, async (app) => {
				page = new Page(app);
				await page.addLayouts();
				await page.playTone('deck-a');
			});
			await page.app.inspect.call('wait_for', {
				instance: 'host',
				interface: 'streamline:on-air@1',
				field: 'active',
				equals: true,
				timeoutMs: 10_000
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		if (streamingRun) await stopStreaming(streamingRun);
	});

	it('asks first, and Cancel, which has the focus, leaves everything as it is', async () => {
		const placesBefore = await page.places();

		await page.pick('evening');
		const question = await page.waitForQuestion();
		assert.match(question, /You are on air\. A song is playing on a deck that the other layout/);
		assert.match(question, /The stream goes on\./);
		await waitUntil('the focus', async () => (await page.focusedText()) === 'Cancel');
		await page.answer('Cancel');
		await waitUntil('the question to close', async () => !(await page.isThere(QUESTION)));

		assert.deepEqual(await page.places(), placesBefore);
		assert.equal(await page.shows('deck-a'), true);
		await page.waitForDeck('deck-a', true);
	});

	it('fades out what plays and then has the windows of the other layout, in the same stream', async (test) => {
		const { listener, probe } = streamingRun;
		const [menuBarBefore, statusBarBefore] = [
			await page.places(MENU_BAR),
			await placements(page.app)
		];
		const lateBefore = await lateBlocks(streamingRun);
		const start = await hear(streamingRun, 2);

		await page.pick('evening');
		await page.waitForQuestion();
		await page.answer('Switch');
		await waitUntil('the windows of evening', () => page.shows('deck-b'));

		assert.equal(await page.shows('deck-a'), false);
		assert.equal(await page.shows('encoders-a'), false);
		await page.openLayouts();
		assert.equal(
			await page.run(
				`return document.querySelector(arguments[0]).getAttribute('aria-checked');`,
				layoutItem('evening')
			),
			'true'
		);
		await page.app.ui.typeInFocused('\uE00C\uE00C');
		await waitUntil('the menus to close', async () => !(await page.isThere('[role="menu"]')));
		assert.deepEqual(await page.places(MENU_BAR), menuBarBefore);
		assert.deepEqual(moved(statusBarBefore, await placements(page.app)), []);
		// What is heard now was rendered a while ago.
		const end = await hear(streamingRun, 3);
		const lateInFade = (await lateBlocks(streamingRun)) - lateBefore;
		const heardFade = measureFade(await decodePart(listener.heard, start, end));
		test.diagnostic(JSON.stringify({ ...heardFade, lateInFade }));
		assert.ok(heardFade.breaks.length <= lateInFade * BREAKS_PER_LATE_BLOCK);
		assert.ok(Math.abs(heardFade.seconds - FADE_SECONDS) < 0.1 + lateInFade * 0.006);
		assert.ok(heardFade.remainder < 0.001);

		await page.playTone('deck-b');
		await hear(streamingRun, 2);
		const [lateBeforeTone, from] = [await lateBlocks(streamingRun), await hear(streamingRun, 2)];
		const to = await hear(streamingRun, 2);
		const lateInTone = (await lateBlocks(streamingRun)) - lateBeforeTone;
		const heardTone = measureTone(await decodePart(listener.heard, from, to));
		test.diagnostic(JSON.stringify({ ...heardTone, lateInTone }));
		// Some of these were late just before what is measured here: the count is of a longer time.
		assertOnlyLateBlocks(heardTone, lateInTone, 0);

		const { health } = await readStats(probe);
		assert.equal(health.encoderDropoutsPcm, 0);
		assert.equal(health.encoderDropoutsNet, 0);
		const longestWaitMs = listener.takeLongestGapMs();
		assert.ok(longestWaitMs < MAX_GAP_MS, `the listener waited ${longestWaitMs} ms`);
		assert.equal(await mountIsLive(icecast, mount), true);
	});

	it('asks nothing when nothing plays', async () => {
		await rpc(page.app.inspect, 'deck_pause', { deckId: 'deck-b' });
		await page.waitForDeck('deck-b', false);

		await page.pick('main');

		await waitUntil('the windows of main', () => page.shows('deck-a'));
		await hear(streamingRun, 1);
	});
});

await describeWithIcecast('a song on a deck that the other layout has too, on air', (icecast) => {
	const mount = uniqueMount('goes-along');
	let streamingRun: StreamingRun;
	let page: Page;

	before(
		async () => {
			streamingRun = await startStreaming(icecast, mount, async (app) => {
				page = new Page(app);
				await page.addLayouts(undefined, SAME_DECK);
				await page.playTone('deck-a');
			});
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		if (streamingRun) await stopStreaming(streamingRun);
	});

	/** The listener hears the whole tone over what `doSwitch` does, and the deck shows it all the time. */
	const playsOnOver = async (report: (text: string) => void, doSwitch: () => Promise<unknown>) => {
		const { listener, probe } = streamingRun;
		await page.recordDecks();
		const [lateBefore, start] = [await lateBlocks(streamingRun), await hear(streamingRun, 2)];
		await doSwitch();
		// What is heard now was rendered a while ago.
		const end = await hear(streamingRun, 3);
		const late = (await lateBlocks(streamingRun)) - lateBefore;
		const heardTone = measureTone(await decodePart(listener.heard, start, end));
		report(JSON.stringify({ ...heardTone, late }));
		// Some of these were late just before what is measured here: the count is of a longer time.
		assertOnlyLateBlocks(heardTone, late, 0);
		const { health } = await readStats(probe);
		assert.equal(health.encoderDropoutsPcm, 0);
		assert.equal(health.encoderDropoutsNet, 0);

		const shown = await page.shownDecks();
		assert.deepEqual(new Set(shown.map(({ title }) => title)), new Set(['tone']));
		const seconds = shown.map((deck) => deck.seconds);
		assert.deepEqual(
			seconds,
			seconds.toSorted((a, b) => a - b),
			'the position went back'
		);
		return shown;
	};

	it('plays on without a question, and the deck of the other layout has it from the start', async (test) => {
		const shown = await playsOnOver(
			(text) => test.diagnostic(text),
			async () => {
				await page.pick('evening');
				await waitUntil('the windows of evening', () => page.shows('deck-b'));
				assert.equal(await page.shows('deck-a'), false);
			}
		);

		assert.deepEqual(new Set(shown.map(({ windowId }) => windowId)), new Set(['deck-a', 'deck-b']));
		await page.waitForDeck('deck-b', true);
	});

	it('is on the deck of the last one after two quick switches', async (test) => {
		await playsOnOver(
			(text) => test.diagnostic(text),
			async () => {
				await page.pick('main');
				await page.pick('evening');
				await waitUntil('the last switch', async () => {
					const open = await rpc(page.app.inspect, 'layout_active', {});
					return isRecord(open) && open.id === 'evening' && (await page.shows('deck-b'));
				});
			}
		);

		assert.equal(await page.shows('deck-a'), false);
		await page.waitForDeck('deck-b', true);
	});

	it('goes on in a stream that has the deck as its input', async (test) => {
		const { inspect } = page.app;
		const [saved] = (await rpc(inspect, 'encoder_list', {})) as Record<string, unknown>[];
		const input = { node: 'deck-b', port: 'out' };
		await rpc(inspect, 'encoder_save', { encoder: { ...saved, input } });
		const encoder = { instance: 'main', interface: 'streamline:encoder@1' };
		await inspect.call('wait_for', {
			...encoder,
			field: 'input',
			equals: input,
			timeoutMs: 10_000
		});
		await hear(streamingRun, 2);

		await playsOnOver(
			(text) => test.diagnostic(text),
			async () => {
				await page.pick('main');
				await waitUntil('the windows of main', () => page.shows('deck-a'));
			}
		);

		const hasFallenBack = { ...encoder, field: 'hasFallenBack', equals: false, timeoutMs: 1_000 };
		await inspect.call('wait_for', hasFallenBack);
		assert.equal(await mountIsLive(icecast, mount), true);
	});
});

/** A layout can have any name. */
const LONG_NAME =
	'De indeling voor de lange zaterdagavond met alle draaitafels en de jingles erbij';

describe('the layouts in a small window, in Dutch', () => {
	let page: Page;

	before(
		async () => {
			const dutch = { LANGUAGE: 'nl', LC_ALL: 'nl_NL.UTF-8' };
			page = await startWithLayouts(dutch, undefined, { main: 'Overdag', evening: LONG_NAME });
			await page.app.inspect.call('set_on_air', { encoderId: 'main', onAir: true });
			await page.playTone('deck-a');
			await page.waitUntilSteady();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await page?.app.stop();
	});

	const isInside = (selector: string) =>
		page.run<boolean>(
			`return [...document.querySelectorAll(arguments[0])].every((element) => {
				const { left, top, right, bottom } = element.getBoundingClientRect();
				return left >= 0 && top >= 0 && right <= innerWidth && bottom <= innerHeight;
			});`,
			selector
		);

	/** Without scrolling. */
	const showsWholeText = () =>
		page.run<boolean>(
			`const text = document.querySelector(arguments[0] + ' p');
			const visible = text.closest('[data-dialog-body]').getBoundingClientRect();
			const { top, bottom } = text.getBoundingClientRect();
			return top >= visible.top && bottom <= visible.bottom;`,
			QUESTION
		);

	const fits = async (size: typeof SMALL_WINDOW, text: RegExp) => {
		const { ui } = page.app;
		await ui.resizeWindow(size.width, size.height);
		await waitUntil('the new size', () =>
			page.run<boolean>(`return innerWidth === arguments[0];`, size.width)
		);
		await dialogsArePlaced(ui);
		const placesBefore = await page.places();

		await page.openLayouts();
		assert.equal(await isInside('[role="menu"]'), true, 'the menus');
		await ui.click(layoutItem('evening'));
		const question = await page.waitForQuestion();
		await dialogsArePlaced(ui);
		assert.match(question, text);
		assert.equal(await isInside(`${QUESTION}, ${QUESTION} button`), true, 'the question');
		assert.equal(await showsWholeText(), true, 'its text');
		await waitUntil('the focus', async () => (await page.focusedText()) === 'Annuleren');
		await page.answer('Annuleren');
		await waitUntil('the question to close', async () => !(await page.isThere(QUESTION)));

		assert.deepEqual(await page.places(), placesBefore);
	};

	for (const size of [SMALL_WINDOW, NORMAL_WINDOW]) {
		it(`fit in ${size.width}x${size.height}, and so does the question`, async () => {
			await fits(size, /Er wordt uitgezonden\. Er speelt een nummer op een deck dat/);
		});
	}

	it('fit with the longest question too, on air and recording', async () => {
		await page.record();
		for (const size of [SMALL_WINDOW, NORMAL_WINDOW]) {
			await fits(size, /Er wordt uitgezonden en opgenomen\. Er speelt een nummer op een deck dat/);
		}
	});
});

describe('another layout while only a recording runs', () => {
	let page: Page;

	before(async () => {
		page = await startWithLayouts();
		await page.playTone('deck-a');
		await page.record();
	});

	after(async () => {
		await page?.app.stop();
	});

	it('asks first, and the recording goes on in its file', async () => {
		await page.pick('evening');
		const question = await page.waitForQuestion();
		assert.match(question, /You are recording\. A song is playing on a deck that the other layout/);
		assert.match(question, /The recording goes on\./);
		await waitUntil('the focus', async () => (await page.focusedText()) === 'Cancel');
		await page.answer('Switch');

		await waitUntil('the windows of evening', () => page.shows('deck-b'));
		await page.waitForRecording();
		const files = await readdir(page.app.dataDir);
		assert.deepEqual(
			files.filter((file) => file.startsWith('show')),
			['show.flac']
		);
	});

	it('asks nothing once the recording stopped', async () => {
		await page.playTone('deck-b');
		await rpc(page.app.inspect, 'encoder_stop', { encoderId: 'recording' });

		await page.pick('main');

		await waitUntil('the windows of main', () => page.shows('deck-a'));
	});
});

describe('another layout off air', () => {
	let page: Page;

	before(async () => {
		page = await startWithLayouts();
	});

	after(async () => {
		await page?.app.stop();
	});

	it('shows an empty deck until the new deck and output are known, and nothing moves then', async () => {
		await page.recordShown();
		await page.holdStatesBack();

		await page.pick('evening');
		await waitUntil('the windows of evening', () => page.shows('deck-b'));
		const before = await page.shownInEvening();
		await page.releaseStates();
		const after = await page.shownInEvening();

		assert.ok(before.texts.some((text) => text.includes('Drop a song here')));
		for (const text of after.texts) assert.doesNotMatch(text, /No audio engine/);
		assert.ok(after.texts.length > before.texts.length, 'the output is known now');
		assert.equal(after.places.length, 1, after.places.join('\n'));
	});
});

/** Without a name of its own, so its title says on which device it plays. */
const unnamedOutput = (id: string, deviceId?: string) => ({
	...instance(id, 'streamline.local-output', 20, 168, ''),
	settingsJson: JSON.stringify({ deviceId })
});

const hasSoundServer = await canRunSoundServer();

describe('the Local Output of another layout', () => {
	/** All that the outputs showed from before the switch until after it. */
	const shownOver = async (
		environment: Record<string, string>,
		status: string,
		deviceOfEvening?: string
	) => {
		const page = await startWithLayouts(environment);
		try {
			await page.saveLayouts(
				[unnamedOutput('output-a')],
				[unnamedOutput('output-b', deviceOfEvening)]
			);
			await page.waitForOutput('output-a', status);
			await page.recordOutputs();

			await page.pick('evening');
			await waitUntil('the windows of evening', () => page.shows('output-b'));
			await page.waitForOutput('output-b', status);

			return await page.shownOutputs();
		} finally {
			await page.app.stop();
		}
	};

	it('says that it has no device from the start, and the one before it does until it goes', async () => {
		const withoutDevice = {
			title: 'Local Output: no device',
			device: 'No output device',
			status: 'No output device. The stream keeps going.',
			hasVolume: true
		};
		assert.deepEqual(await shownOver({}, 'none'), [
			{ windowId: 'output-a', ...withoutDevice },
			{ windowId: 'output-b', ...withoutDevice }
		]);
	});

	describe('on a device', { skip: !hasSoundServer }, () => {
		const HEADPHONES = 'streamline-e2e-headphones';
		let soundServer: SoundServer;

		before(async () => {
			soundServer = await SoundServer.start();
			await soundServer.addOutput(HEADPHONES);
		});

		after(async () => {
			await soundServer?.stop();
		});

		const speakers = {
			title: `Local Output: ${OUTPUT_NAME}`,
			device: `${OUTPUT_NAME} (default)`,
			status: '',
			hasVolume: true
		};
		const headphones = {
			...speakers,
			title: `Local Output: ${HEADPHONES}`,
			device: HEADPHONES
		};

		it('shows the same one all the time when both play on it', async () => {
			assert.deepEqual(await shownOver(soundServer.appEnvironment, 'open'), [
				{ windowId: 'output-a', ...speakers },
				{ windowId: 'output-b', ...speakers }
			]);
		});

		it('shows its own one from the start when that opens for it', async () => {
			const shown = await shownOver(soundServer.appEnvironment, 'open', `pipewire:${HEADPHONES}`);
			assert.deepEqual(shown, [
				{ windowId: 'output-a', ...speakers },
				{ windowId: 'output-b', ...headphones }
			]);
		});
	});
});

describe('another layout in an app without an audio engine', () => {
	it('says in the new deck and output that there is none', async () => {
		const page = await startWithLayouts({ STREAMLINE_AUDIO_BACKEND: 'unknown' });
		try {
			await page.recordShown();

			await page.pick('evening');
			await waitUntil('the windows of evening', () => page.shows('deck-b'));

			const { texts } = await page.shownInEvening();
			assert.ok(texts.some((text) => text.includes("No audio engine, so the deck can't play")));
			assert.ok(texts.some((text) => text.includes('No audio engine, so nothing plays here.')));
			assert.ok(texts.every((text) => !text.includes('Drop a song here')));
		} finally {
			await page.app.stop();
		}
	});
});

describe('quitting right after a switch', () => {
	let dataDir: string;

	before(async () => {
		dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
	});

	after(async () => {
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('does not wait for the fade, and the app opens with the new layout', async () => {
		const page = await startWithLayouts({}, dataDir);
		try {
			await page.playTone('deck-a');
			await page.pick('evening');
			await waitUntil('the switch', async () => {
				const open = await rpc(page.app.inspect, 'layout_active', {});
				return isRecord(open) && open.id === 'evening';
			});
			assert.equal(await page.shows('deck-a'), true, 'the song still fades out');

			await page.app.inspect.call('close_main_window');
			await waitUntil(
				'the app to be gone',
				async () => (await appProcessIds(dataDir)).length === 0,
				QUIT_TIMEOUT_MS
			);
		} finally {
			await page.app.stop();
		}

		const app = await startApp({ environment: NULL_BACKEND, dataDir });
		try {
			const again = new Page(app);
			await waitUntil('the windows of evening', () => again.shows('deck-b'), SHELL_TIMEOUT_MS);
			assert.equal(await again.shows('deck-a'), false);
		} finally {
			await app.stop();
		}
	});
});
