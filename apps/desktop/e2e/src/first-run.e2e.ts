import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const WORKSPACE = 'main > div';
const WINDOWS = `${WORKSPACE} > section[aria-label]`;

interface Rect {
	x: number;
	y: number;
	width: number;
	height: number;
}

interface Place extends Rect {
	title: string;
	isFilled: boolean;
	isScrolling: boolean;
}

/** A fresh data folder has no layout at all, so everything on screen is the first-run layout. */
describe('the first run', () => {
	let app: RunningApp;

	before(
		async () => {
			app = await startApp({
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the heading',
				async () => (await app.ui.text('h1')) === 'Streamline',
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(() => app?.stop());

	const places = () =>
		app.ui.executeScript<{ workspace: Rect; windows: Place[] }>(
			`const rect = (element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			};
			return {
				workspace: rect(document.querySelector(arguments[0])),
				windows: [...document.querySelectorAll(arguments[1])].map((section) => ({
					title: section.getAttribute('aria-label'),
					...rect(section),
					isFilled: section.lastElementChild.childElementCount > 0,
					isScrolling: [...section.lastElementChild.querySelectorAll('*')].some(
						(element) =>
							['auto', 'scroll'].includes(getComputedStyle(element).overflowY) &&
							element.scrollHeight > element.clientHeight
					)
				}))
			};`,
			WORKSPACE,
			WINDOWS
		);

	const fourWindows = () =>
		waitUntil(
			'the four windows',
			async () => {
				const { workspace, windows } = await places();
				return windows.length === 4 && { workspace, windows };
			},
			SHELL_TIMEOUT_MS
		);

	const isInside = (place: Rect, workspace: Rect) =>
		place.x >= workspace.x &&
		place.y >= workspace.y &&
		place.x + place.width <= workspace.x + workspace.width &&
		place.y + place.height <= workspace.y + workspace.height;

	it('shows the Deck, the Library, the Local Output and the Encoders, each with its module in it', async () => {
		const { windows } = await fourWindows();

		assert.deepEqual(windows.map(({ title }) => title).sort(), [
			'Deck',
			'Encoders',
			'Library',
			'Local Output'
		]);
		assert.deepEqual(
			windows.filter(({ isFilled }) => !isFilled).map(({ title }) => title),
			[]
		);
	});

	it('shows each module whole, with nothing hidden behind a scrollbar', async () => {
		const { windows } = await fourWindows();

		assert.deepEqual(
			windows.filter(({ isScrolling }) => isScrolling).map(({ title }) => title),
			[]
		);
	});

	it('makes it the one layout, active, in the database', async () => {
		const layouts = await app.inspect.call<unknown>('rpc', { command: 'layout_list', args: {} });

		assert.ok(Array.isArray(layouts) && layouts.length === 1);
		const [layout] = layouts;
		assert.ok(isRecord(layout));
		assert.equal(layout.name, 'Default');
		assert.equal(layout.isActive, true);
	});

	it('places the windows apart and inside the workspace', async () => {
		const { workspace, windows } = await fourWindows();

		for (const place of windows) {
			assert.ok(isInside(place, workspace), `${place.title} sticks out of the workspace`);
		}
		for (const [index, first] of windows.entries()) {
			for (const second of windows.slice(index + 1)) {
				const isApart =
					first.x + first.width <= second.x ||
					second.x + second.width <= first.x ||
					first.y + first.height <= second.y ||
					second.y + second.height <= first.y;
				assert.ok(isApart, `${first.title} covers ${second.title}`);
			}
		}
	});

	it('keeps every window inside a small window', async () => {
		await app.ui.resizeWindow(800, 560);
		const { workspace, windows } = await waitUntil(
			'every window inside the small workspace',
			async () => {
				const found = await places();
				return (
					found.workspace.width <= 800 &&
					found.windows.every((place) => isInside(place, found.workspace)) &&
					found
				);
			},
			SHELL_TIMEOUT_MS
		);

		assert.equal(windows.length, 4);
		assert.ok(workspace.width <= 800);
	});
});

describe('the first run on a Dutch system', () => {
	let app: RunningApp;

	before(
		async () => {
			app = await startApp({
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'nl', LC_ALL: 'nl_NL.UTF-8' }
			});
		},
		{ timeout: 120_000 }
	);

	after(() => app?.stop());

	it('names the layout and its windows in Dutch', async () => {
		const titles = await waitUntil(
			'the four windows',
			async () => {
				const found = await app.ui.executeScript<string[]>(
					`return [...document.querySelectorAll(arguments[0])].map((section) => section.getAttribute('aria-label'));`,
					WINDOWS
				);
				return found.length === 4 && found;
			},
			SHELL_TIMEOUT_MS
		);

		assert.deepEqual(titles.sort(), ['Bibliotheek', 'Deck', 'Encoders', 'Lokale uitvoer']);
		const layouts = await app.inspect.call<unknown>('rpc', { command: 'layout_list', args: {} });
		assert.ok(Array.isArray(layouts) && isRecord(layouts[0]));
		assert.equal(layouts[0].name, 'Standaard');
	});
});
