import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { moved, placements, slotText, type Placement } from './status-bar.ts';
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
				'the heading',
				async () => (await app.ui.text('h1')) === 'Streamline',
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
			const measure = () => [...document.querySelectorAll('[data-slot]')].map((element) => {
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
			return [...document.querySelectorAll('[data-slot]')].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { slot: element.dataset.slot, x, y, width, height };
			});
		`);

		assert.deepEqual(moved(before, after), []);
	});
});
