import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The app writes the layout half a second after its last change, and the test closes the app. */
const LAYOUT_SAVED_MS = 1_500;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };

const DIALOG = '[role="dialog"]';
const LIBRARY_DEFAULTS = '{"compact":true}';
const ENCODERS_DEFAULTS = '{"showMeters":false}';

const libraryWindow = (id: string, x: number, settingsJson: string) => ({
	id,
	moduleId: 'library',
	title: id,
	x,
	y: 20,
	width: 500,
	height: 420,
	zIndex: 1,
	minimized: false,
	settingsJson
});

type Rect = { x: number; y: number; width: number; height: number };

/** Every part of the dialog by its path in it, and where it is. */
const MEASURE_DIALOG = `
	const found = {};
	const walk = (element, path) => {
		const { x, y, width, height } = element.getBoundingClientRect();
		found[element.tagName.toLowerCase() + ' ' + path.join('.')] = { x, y, width, height };
		[...element.children].forEach((child, index) => walk(child, [...path, index]));
	};
	walk(document.querySelector(arguments[0]), []);
	return found;
`;

describe('the defaults of the module windows and the values of their own, in the real app', () => {
	let dataDir: string;
	let app: RunningApp | undefined;

	const rpc = <T>(command: string, args: object = {}) =>
		app!.inspect.call<T>('rpc', { command, args });

	const defaults = () => rpc<Record<string, string>>('window_defaults');

	const settingsOfWindows = async () => {
		const layout = await rpc<unknown>('layout_active');
		assert.ok(isRecord(layout) && Array.isArray(layout.instances));
		return Object.fromEntries(
			layout.instances
				.filter(isRecord)
				.map(({ id, settingsJson }) => [String(id), String(settingsJson)])
		);
	};

	const start = async () => {
		app = await startApp({ environment: ENVIRONMENT, dataDir });
		await ignoreFocusLossOfTheSystem(app);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('has no defaults on a new profile', async () => {
		assert.deepEqual(await defaults(), {});
	});

	it('keeps the default of each module and the own value of a window after a restart', async () => {
		await rpc('layout_save', {
			layout: {
				id: 'e2e',
				name: 'E2E',
				isActive: true,
				createdAt: 0,
				updatedAt: 0,
				instances: [libraryWindow('library-a', 20, '{}'), libraryWindow('library-b', 540, '{}')]
			}
		});
		await rpc('window_defaults_merge', { moduleId: 'library', changesJson: LIBRARY_DEFAULTS });
		await rpc('window_defaults_merge', {
			moduleId: 'streamline.encoders',
			changesJson: ENCODERS_DEFAULTS
		});
		await rpc('layout_update_instance', {
			instanceId: 'library-a',
			patch: { settingsJson: '{"compact":false}' }
		});
		assert.deepEqual(await defaults(), {
			library: LIBRARY_DEFAULTS,
			'streamline.encoders': ENCODERS_DEFAULTS
		});

		await sleep(LAYOUT_SAVED_MS);
		await app!.stop({ keepData: true });
		await start();

		assert.deepEqual(await defaults(), {
			library: LIBRARY_DEFAULTS,
			'streamline.encoders': ENCODERS_DEFAULTS
		});
		assert.deepEqual(await settingsOfWindows(), {
			'library-a': '{"compact":false}',
			'library-b': '{}'
		});
	});

	it('changes only the keys a save names, and touches no other module', async () => {
		await rpc('window_defaults_merge', { moduleId: 'library', changesJson: '{"tips":false}' });
		await rpc('window_defaults_merge', { moduleId: 'library', changesJson: '{"compact":false}' });

		const found = await defaults();
		assert.deepEqual(Object.keys(found).sort(), ['library', 'streamline.encoders']);
		assert.deepEqual(JSON.parse(found.library), { compact: false, tips: false });
		assert.equal(found['streamline.encoders'], ENCODERS_DEFAULTS);
	});

	describe('the settings dialog of the Library, whose settings all its windows share', () => {
		const GEAR = 'section[data-window-id="library-a"] button[title="Settings"]';

		const measureDialog = () => app!.ui.executeScript<Record<string, Rect>>(MEASURE_DIALOG, DIALOG);

		const buttonNames = () =>
			app!.ui.executeScript<string[]>(
				`return [...document.querySelectorAll(arguments[0] + ' button')].map((button) => button.getAttribute('aria-label') ?? button.textContent.trim());`,
				DIALOG
			);

		const switches = () =>
			app!.ui.executeScript<boolean[]>(
				`return [...document.querySelectorAll(arguments[0] + ' [role="switch"]')].map((input) => input.checked);`,
				DIALOG
			);

		before(async () => {
			await waitUntil(
				'the gear of the Library',
				() =>
					app!.ui.executeScript<boolean>(
						`return Boolean(document.querySelector(arguments[0]));`,
						GEAR
					),
				SHELL_TIMEOUT_MS
			);
			await app!.ui.click(GEAR);
			await waitUntil('the dialog', () =>
				app!.ui.executeScript<boolean>(
					`return Boolean(document.querySelector(arguments[0]));`,
					DIALOG
				)
			);
		});

		it('shows no mark, no reset button and no button for a default, and the apply buttons are gone', async () => {
			assert.deepEqual(await buttonNames(), ['Close']);
			assert.equal(
				await app!.ui.executeScript<number>(
					`return document.querySelectorAll(arguments[0] + ' [aria-label="This window has its own value"]').length;`,
					DIALOG
				),
				0
			);
		});

		it('moves nothing when a switch is changed', async () => {
			const before = await measureDialog();
			const [first] = await switches();

			await app!.ui.click(`${DIALOG} label`);
			await waitUntil('the switch to change', async () => (await switches())[0] !== first);

			assert.deepEqual(await measureDialog(), before);
		});
	});
});
