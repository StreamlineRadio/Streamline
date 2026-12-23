import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import {
	crowded,
	moved,
	placements,
	STATUS_BAR_SLOTS,
	slotText,
	type Placement
} from './status-bar.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The width and height of the warning slot, `size-4`. */
const WARNING_SLOT_PX = 16;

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

const NARROW_WINDOW = { width: 800, height: 560 };

interface Language {
	name: string;
	locale: string;
	load: string;
	encoders: { none: string; one: string; many: string };
}

const LANGUAGES: Language[] = [
	{
		name: 'English',
		locale: 'en_GB.UTF-8',
		load: 'Load',
		encoders: { none: '0 encoders active', one: '1 encoder active', many: '10 encoders active' }
	},
	{
		name: 'Dutch',
		locale: 'nl_NL.UTF-8',
		load: 'Belasting',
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
	});
}
