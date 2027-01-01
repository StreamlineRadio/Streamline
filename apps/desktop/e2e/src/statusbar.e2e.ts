import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, twoFreePorts, type RunningApp } from './app.ts';
import {
	crowded,
	moved,
	placements,
	STATUS_BAR_SLOTS,
	slotText,
	type Placement
} from './status-bar.ts';
import { toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The width and height of the warning slot, `size-4`. */
const WARNING_SLOT_PX = 16;
/**
 * The bar reads the encoders in the store at least twice for each start and stop. WebKitGTK 2.52
 * stops calling the iterator of a set that is spread after some hundreds of times.
 */
const ENCODER_STARTS = 600;
/** One script has to be done within the script timeout of the driver. */
const STARTS_PER_SCRIPT = 100;

describe('the status bar of the real app', () => {
	let app: RunningApp;

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('shows the CPU, the render load, the master level and the clock from the host', async () => {
		await waitUntil('the CPU', async () => /^CPU: \d+%$/.test(await slotText(app, 'cpu')));
		await waitUntil('the load', async () => /^Load: \d+%$/.test(await slotText(app, 'load')));
		await waitUntil('the clock', async () => /^\d\d:\d\d:\d\d$/.test(await slotText(app, 'clock')));

		const level = await app.ui.executeScript<number>(
			`return Number(document.querySelector('[role="meter"]').getAttribute('aria-valuenow'));`
		);
		assert.ok(level >= -60 && level <= 0, `the master level is ${level} dB`);
	});

	it('draws the master level under the release CSP, which refuses injected styles', async () => {
		const clipPath = await app.ui.executeScript<string>(
			`return getComputedStyle(document.querySelector('[role="meter"] .level-fill')).clipPath;`
		);

		assert.match(clipPath, /^inset\(/);
	});

	it('is off air with no encoders active until an encoder streams', async () => {
		assert.equal(await slotText(app, 'on-air-label'), 'OFF AIR');
		assert.equal(await slotText(app, 'encoders'), '0 encoders active');
	});

	it('keeps the warning slot at its size, so a warning takes no room', async () => {
		const [warning] = (await placements(app)).filter(({ slot }) => slot === 'warning');

		assert.equal(warning.width, WARNING_SLOT_PX);
		assert.equal(warning.height, WARNING_SLOT_PX);
	});

	it('moves nothing when a value changes its length, up to three digits', async () => {
		const before = await placements(app);

		const after = await app.ui.executeScript<Placement[][]>(`
			const measure = () => [...document.querySelectorAll(${JSON.stringify(STATUS_BAR_SLOTS)})].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { slot: element.dataset.slot, x, y, width, height };
			});
			const slot = (name) => document.querySelector('[data-slot="' + name + '"]');
			const changes = [
				['cpu', 'CPU: 5%'], ['cpu', 'CPU: 42%'], ['cpu', 'CPU: 999%'],
				['load', 'Load: 5%'], ['load', 'Load: 130%'], ['load', 'Load: 999%'],
				['clock', '09:05:01'], ['clock', '23:59:59'],
				['on-air-label', 'ON AIR'], ['on-air-label', 'OFF AIR'],
				['encoders', '10 encoders active'], ['encoders', '1 encoder active']
			];
			return changes.map(([name, text]) => {
				slot(name).textContent = text;
				return measure();
			});
		`);

		for (const placementsAfterChange of after) {
			assert.deepEqual(moved(before, placementsAfterChange, ['encoders']), []);
		}
	});

	it('keeps the bold ON AIR label in the room of the label for OFF AIR', async () => {
		const before = await placements(app);

		const after = await app.ui.executeScript<Placement[]>(`
			const label = document.querySelector('[data-slot="on-air-label"]');
			label.textContent = 'ON AIR';
			label.classList.add('font-bold');
			return [...document.querySelectorAll(${JSON.stringify(STATUS_BAR_SLOTS)})].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { slot: element.dataset.slot, x, y, width, height };
			});
		`);

		assert.deepEqual(moved(before, after), []);
	});
});

describe('the encoder count in the status bar of the real app', () => {
	let app: RunningApp;

	const invoke = (command: string, args: object) => app.inspect.call('rpc', { command, args });

	before(
		async () => {
			app = await startApp({
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			// Nothing listens there, so a started encoder stays active while it keeps trying.
			const [port] = await twoFreePorts();
			const server = { host: '127.0.0.1', port, tls: false };
			for (const encoderId of ['first', 'second']) {
				await invoke('encoder_save', {
					encoder: {
						...server,
						name: encoderId,
						encoderId,
						bitrateKbps: 128,
						sampleRate: 48_000,
						channels: 2,
						mount: '/live',
						publicListing: false
					}
				});
				await invoke('secret_keep_in_memory', { encoderId, server, password: 'hackme' });
			}
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it(
		'still counts an encoder after more than a thousand changes',
		{ timeout: 120_000 },
		async () => {
			for (let done = 0; done < ENCODER_STARTS; done += STARTS_PER_SCRIPT) {
				await app.ui.executeScript(
					`const [starts, done] = arguments;
				const invoke = window.__TAURI_INTERNALS__.invoke;
				const slot = document.querySelector('[data-slot="encoders"]');
				const shows = (text, start) => new Promise((resolve, reject) => {
					const matches = () => slot.textContent.trim() === text;
					if (matches()) return resolve();
					const observer = new MutationObserver(() => {
						if (!matches()) return;
						observer.disconnect();
						clearTimeout(timer);
						resolve();
					});
					const timer = setTimeout(() => {
						observer.disconnect();
						reject(new Error('at start ' + start + ' the bar says "' + slot.textContent.trim() + '", not "' + text + '"'));
					}, 5000);
					observer.observe(slot, { subtree: true, childList: true, characterData: true });
				});
				return (async () => {
					for (let start = done; start < done + starts; start++) {
						await invoke('encoder_start', { encoderId: 'first', entered: null });
						await shows('1 encoder active', start);
						await invoke('encoder_stop', { encoderId: 'first' });
						await shows('0 encoders active', start);
					}
					return null;
				})();`,
					STARTS_PER_SCRIPT,
					done
				);
			}

			// An encoder that was not in the store yet: the bar has to follow the set to see it.
			await invoke('encoder_start', { encoderId: 'second', entered: null });

			await waitUntil(
				'the second encoder in the count',
				async () => (await slotText(app, 'encoders')) === '1 encoder active'
			);
		}
	);
});

/** The tooltip on the master level, which is only there while the mouse or the focus is on it. */
const LOUDNESS = '[data-slot="master-level"] [role="tooltip"]';
/** The line in it that compares the loudness with the target. */
const COMPARISON = `${LOUDNESS} [data-testid="loudness-comparison"]`;

const setLoudnessTarget = (app: RunningApp, value: number) =>
	app.inspect.call('rpc', {
		command: 'settings_set',
		args: { key: 'ui.loudnessTarget', value }
	});
/** The room that a tooltip takes, and whether its values are on one line. */
interface Size {
	x: number;
	y: number;
	width: number;
	height: number;
	isOneLine: boolean;
}

describe('the level of the master in the real app', () => {
	let app: RunningApp;
	let dataDir: string;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const middleOf = async (selector: string) => {
		const place = await run<Size>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x, y, width, height };`,
			selector
		);
		return { x: place.x + place.width / 2, y: place.y + place.height / 2 };
	};
	/** Where the marks of the highest level are on the bars of a meter, from 0 to 1. */
	const marks = (meter: string) =>
		run<number[]>(
			`return [...document.querySelectorAll(arguments[0] + ' .level-peak')].map((mark) => {
				const percents = getComputedStyle(mark).clipPath.match(/[\\d.]+(?=%)/g);
				return Number(percents.at(-1)) / 100;
			});`,
			meter
		);

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-master-level-'));
			await writeFile(path.join(dataDir, 'tone.wav'), toneWav(120));
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			const moduleWindow = (id: string, moduleId: string, x: number) => ({
				id,
				moduleId,
				title: '',
				x,
				y: 20,
				width: 480,
				height: 208,
				zIndex: 1,
				minimized: false,
				settingsJson: '{}'
			});
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [
							moduleWindow('deck-1', 'streamline.deck', 20),
							moduleWindow('encoders-1', 'streamline.encoders', 520)
						]
					}
				}
			});
			await app.ui.reload();
			const duration = '[data-window-id="deck-1"] [data-testid="deck-duration"]';
			await waitUntil(
				'the deck',
				() => run<boolean>('return document.querySelector(arguments[0]) !== null;', duration),
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('drop_files', {
				paths: [path.join(dataDir, 'tone.wav')],
				at: { ...(await middleOf(duration)), shift: false }
			});
			const play = '[data-window-id="deck-1"] button[title="Play"]:enabled';
			await waitUntil('the song', () =>
				run<boolean>('return document.querySelector(arguments[0]) !== null;', play)
			);
			await app.ui.click(play);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('has the loudness and the true peak of the sound in its tooltip', async () => {
		await app.ui.withPointerAt(await middleOf('[data-slot="master-level"]'), async () => {
			const values = () =>
				run<string[]>(
					`return [...document.querySelectorAll('${LOUDNESS} dd')].map((value) => value.textContent);`
				);

			// The tone is at -9 dBFS RMS. BS.1770 adds up its channels, so it is about 3 LU louder.
			await waitUntil('the loudness of the tone', async () => {
				const [momentary, shortTerm, truePeak] = await values();
				return (
					/^-[67]\.\d LUFS$/.test(momentary) &&
					/^-[67]\.\d LUFS$/.test(shortTerm) &&
					/^-(6\.[01]|5\.9) dBTP$/.test(truePeak)
				);
			});
		});
	});

	it('loses its tooltip when the mouse leaves, also after a click', async () => {
		const level = await middleOf('[data-slot="master-level"]');
		const isShown = () => run<boolean>(`return document.querySelector('${LOUDNESS}') !== null;`);

		await app.ui.clickAt(level);
		await waitUntil('the tooltip under the mouse', isShown);
		await app.ui.movePointer({ x: level.x, y: level.y - 200 });
		await waitUntil('the tooltip to go', async () => !(await isShown()));
	});

	it('has a mark at the highest level in the Encoders window, and none in the status bar', async () => {
		await waitUntil('the marks', async () => {
			const places = await marks('[data-window-id="encoders-1"] [role="meter"]');
			// -9 dB on a scale from -60 to 0.
			return places.length === 2 && places.every((place) => Math.abs(place - 0.85) < 0.03);
		});
		assert.deepEqual(await marks('[data-slot="master-level"] [role="meter"]'), []);
	});

	it('says how far the loudness is from a target, and nothing of one without', async () => {
		await app.ui.withPointerAt(await middleOf('[data-slot="master-level"]'), async () => {
			const line = () =>
				run<string | null>(
					`return document.querySelector(arguments[0])?.textContent.trim() ?? null;`,
					COMPARISON
				);
			const says = (what: string, expected: RegExp) =>
				waitUntil(what, async () => expected.test((await line()) ?? ''));
			const size = () =>
				run<{ width: number; height: number }>(
					`const { width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
					return { width, height };`,
					LOUDNESS
				);
			await waitUntil('the tooltip', () =>
				run<boolean>('return document.querySelector(arguments[0]) !== null;', LOUDNESS)
			);
			const withoutTarget = await size();
			assert.equal(await line(), null);

			// The tone is about -6.7 LUFS.
			await setLoudnessTarget(app, -16);
			await says('the loudness above', /^(9|10)\.\d LU above the target of -16 LUFS$/);
			const above = await size();
			assert.ok(above.height > withoutTarget.height, 'the tooltip has no line more');
			await setLoudnessTarget(app, -7);
			await says('the loudness on target', /^On target$/);
			await setLoudnessTarget(app, -1);
			await says('the loudness below', /^[56]\.\d LU below the target of -1 LUFS$/);

			await setLoudnessTarget(app, -16);
			await says('the loudness above again', /above the target of -16 LUFS$/);
			await app.ui.executeScript(
				`document.querySelector('[data-window-id="deck-1"] button[title="Pause"]').click();
				return null;`
			);
			await says('a dash in silence', /^–$/);
			assert.deepEqual(await size(), above);

			await setLoudnessTarget(app, 0);
			await waitUntil('the line to go', async () => (await line()) === null);
			assert.deepEqual(await size(), withoutTarget);
		});
	});
});

const NARROW_WINDOW = { width: 800, height: 560 };

interface Language {
	name: string;
	locale: string;
	load: string;
	loudness: [momentary: string, shortTerm: string, truePeak: string];
	/** Every kind of line that compares with a target of -16 LUFS, with the widest numbers. */
	comparisons: string[];
	encoders: { none: string; one: string; many: string };
}

const LANGUAGES: Language[] = [
	{
		name: 'English',
		locale: 'en_GB.UTF-8',
		load: 'Load',
		loudness: ['Momentary (0.4 s)', 'Short-term (3 s)', 'True peak'],
		comparisons: [
			'–',
			'On target',
			'88.8 LU above the target of -16 LUFS',
			'88.8 LU below the target of -16 LUFS'
		],
		encoders: { none: '0 encoders active', one: '1 encoder active', many: '10 encoders active' }
	},
	{
		name: 'Dutch',
		locale: 'nl_NL.UTF-8',
		load: 'Belasting',
		loudness: ['Momentaan (0,4 s)', 'Korte termijn (3 s)', 'True peak'],
		comparisons: [
			'–',
			'Op het doel',
			'88,8 LU boven het doel van -16 LUFS',
			'88,8 LU onder het doel van -16 LUFS'
		],
		encoders: { none: '0 encoders actief', one: '1 encoder actief', many: '10 encoders actief' }
	}
];

for (const language of LANGUAGES) {
	describe(`the status bar of the real app in a window of ${NARROW_WINDOW.width} px, in ${language.name}`, () => {
		let app: RunningApp;
		let oneLine: Placement[];

		const windowWidth = () => app.ui.executeScript<number>('return window.innerWidth;');

		/** Sets what the host would show, as the existing tests do, and measures the bar. */
		const show = (state: {
			cpu: number;
			load: number;
			onAir: boolean;
			encoders: string;
			warning: boolean;
		}) =>
			app.ui.executeScript<Placement[]>(
				`
				const slot = (name) => document.querySelector('[data-slot="' + name + '"]');
				const state = arguments[0];
				const label = slot('on-air-label');
				slot('cpu').textContent = 'CPU: ' + state.cpu + '%';
				slot('load').textContent = arguments[1] + ': ' + state.load + '%';
				label.textContent = state.onAir ? 'ON AIR' : 'OFF AIR';
				label.classList.toggle('font-bold', state.onAir);
				slot('encoders').textContent = state.encoders;
				slot('warning').innerHTML = state.warning
					? '<button type="button" class="rounded-sm text-warning-400"><svg viewBox="0 0 512 512" width="12" height="12" fill="currentColor"><path d="M256 0 512 480H0Z"/></svg></button>'
					: '';
				return [...document.querySelectorAll(${JSON.stringify(STATUS_BAR_SLOTS)})].map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { slot: element.dataset.slot, x, y, width, height };
				});
			`,
				{ ...state },
				language.load
			);

		before(
			async () => {
				app = await startApp({
					environment: {
						STREAMLINE_AUDIO_BACKEND: 'null',
						LC_ALL: language.locale,
						LANGUAGE: language.locale.slice(0, 2)
					}
				});
				await waitUntil(
					'the menu bar',
					async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
					SHELL_TIMEOUT_MS
				);
				await waitUntil(`the load in ${language.name}`, async () =>
					new RegExp(`^${language.load}: \\d+%$`).test(await slotText(app, 'load'))
				);
				oneLine = await placements(app);
				await app.ui.resizeWindow(NARROW_WINDOW.width, NARROW_WINDOW.height);
				await waitUntil(
					'the narrow window',
					async () => (await windowWidth()) <= NARROW_WINDOW.width
				);
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
		});

		it('keeps every label on one line, apart from the others and inside the window', async () => {
			assert.deepEqual(crowded(await placements(app), oneLine, await windowWidth()), []);
		});

		it('moves nothing when a value changes its length, on air, with a warning or not', async () => {
			const quiet = { cpu: 0, load: 7, onAir: false, encoders: language.encoders.none };
			const before = await show({ ...quiet, warning: false });

			const states = [
				{ ...quiet, cpu: 5, load: 5, warning: false },
				{ ...quiet, cpu: 42, load: 130, warning: false },
				{ ...quiet, cpu: 999, load: 999, warning: false },
				{ ...quiet, cpu: 999, load: 999, warning: true },
				{ ...quiet, onAir: true, encoders: language.encoders.one, warning: false },
				{ ...quiet, onAir: true, encoders: language.encoders.one, warning: true },
				{ cpu: 999, load: 999, onAir: true, encoders: language.encoders.many, warning: true },
				{ ...quiet, cpu: 7, load: 3, onAir: true, encoders: language.encoders.one, warning: true }
			];
			for (const state of states) {
				const after = await show(state);
				const width = await windowWidth();
				assert.deepEqual(moved(before, after, ['encoders']), [], JSON.stringify(state));
				assert.deepEqual(crowded(after, oneLine, width), [], JSON.stringify(state));
			}
		});

		it('shows the loudness over the bar while the mouse is on the level, and moves nothing', async () => {
			const before = await placements(app);
			const level = before.find(({ slot }) => slot === 'master-level');
			assert.ok(level);
			const middle = { x: level.x + level.width / 2, y: level.y + level.height / 2 };

			await app.ui.withPointerAt(middle, async () => {
				await waitUntil('the tooltip', () =>
					app.ui.executeScript(`return document.querySelector('${LOUDNESS}') !== null;`)
				);
				// The longest that the numbers get, and the shortest.
				const sizes = await app.ui.executeScript<Size[]>(
					`const tooltip = document.querySelector('${LOUDNESS}');
					const values = [...tooltip.querySelectorAll('dd')];
					return arguments[0].map((texts) => {
						values.forEach((value, index) => (value.textContent = texts[index]));
						const { x, y, width, height } = tooltip.getBoundingClientRect();
						const isOneLine = values.every((value) => value.scrollWidth <= value.clientWidth);
						return { x, y, width, height, isOneLine };
					});`,
					[
						['–', '–', '–'],
						['-70.0 LUFS', '-70.0 LUFS', '-60.0 dBTP']
					]
				);
				const names = await app.ui.executeScript<string[]>(
					`return [...document.querySelectorAll('${LOUDNESS} dt')].map((name) => name.textContent);`
				);

				assert.deepEqual(names, language.loudness);
				assert.deepEqual(sizes[0], sizes[1]);
				assert.ok(sizes[0].isOneLine);
				assert.ok(sizes[0].x >= 0 && sizes[0].x + sizes[0].width <= (await windowWidth()));
				assert.ok(sizes[0].y + sizes[0].height <= level.y);
				assert.deepEqual(moved(before, await placements(app)), []);
			});
		});

		it('keeps the size of the tooltip whatever its line on the target says, and stays in the window', async () => {
			await setLoudnessTarget(app, -16);
			const before = await placements(app);
			const level = before.find(({ slot }) => slot === 'master-level');
			assert.ok(level);
			const middle = { x: level.x + level.width / 2, y: level.y + level.height / 2 };

			await app.ui.withPointerAt(middle, async () => {
				await waitUntil('the line on the target', () =>
					app.ui.executeScript(`return document.querySelector(arguments[0]) !== null;`, COMPARISON)
				);
				const sizes = await app.ui.executeScript<Size[]>(
					`const tooltip = document.querySelector(arguments[1]);
					const line = document.querySelector(arguments[2]);
					const lineHeight = parseFloat(getComputedStyle(line).lineHeight);
					return arguments[0].map((text) => {
						line.textContent = text;
						const { x, y, width, height } = tooltip.getBoundingClientRect();
						const isOneLine = line.getBoundingClientRect().height < lineHeight * 1.5;
						return { x, y, width, height, isOneLine };
					});`,
					language.comparisons,
					LOUDNESS,
					COMPARISON
				);

				for (const size of sizes) assert.deepEqual(size, sizes[0]);
				assert.ok(sizes[0].isOneLine);
				assert.ok(sizes[0].x >= 0 && sizes[0].x + sizes[0].width <= (await windowWidth()));
				assert.ok(sizes[0].y >= 0 && sizes[0].y + sizes[0].height <= level.y);
				assert.deepEqual(moved(before, await placements(app)), []);
			});
		});
	});
}
