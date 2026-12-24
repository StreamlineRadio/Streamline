import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' };
const WINDOWS = 'main > div > section[data-window-id]';
/** Parts only the Deck, the Library and the Local Output have, so a window with one has its module. */
const MODULE_MARKERS = [
	'[data-deck-window]',
	'[data-library-list]',
	'[data-testid="local-output-status"]'
];

/**
 * Turns the data of the first run into what the app before the new module ids left behind: the Deck
 * and the Library windows have their old ids, a window of a module the app does not know sits in
 * the layout, a layout is named "deck", the window defaults sit under the old ids, and the
 * migration that renames them has not run.
 */
const PROFILE_BEFORE_MODULE_IDS = `
	UPDATE module_instances SET module_id = 'deck' WHERE module_id = 'streamline.deck';
	UPDATE module_instances SET module_id = 'library' WHERE module_id = 'streamline.library';
	INSERT INTO module_instances (id, layout_id, module_id, title, x, y, width, height, z_index, settings_json)
		SELECT 'plugin-a', id, 'acme.thing', 'Plugin', 900, 20, 300, 200, 9, '{"keep":"me"}'
		FROM layouts WHERE is_active = 1;
	INSERT INTO layouts (id, name, is_active, created_at, updated_at) VALUES ('deck', 'deck', 0, 1, 1);
	INSERT INTO module_instances (id, layout_id, module_id, title, x, y, width, height, z_index, settings_json)
		VALUES ('deck', 'deck', 'deck', 'deck', 10, 10, 400, 300, 1, '{}');
	INSERT INTO settings (key, value) VALUES
		('windowDefaults.library', '{"compactView":true}'),
		('windowDefaults.deck', '{"tips":false}'),
		('windowDefaults.streamline.encoders', '{"showMeters":false}');
	DELETE FROM refinery_schema_history WHERE version = 6;
`;

const OLDER_EXPORT = JSON.stringify({
	id: 'main',
	name: 'deck',
	isActive: true,
	createdAt: 1,
	updatedAt: 2,
	instances: ['deck', 'library', 'streamline.encoders', 'acme.thing'].map((moduleId, index) => ({
		id: `${moduleId}-a`,
		moduleId,
		title: moduleId,
		x: 10 * index,
		y: 20,
		width: 300,
		height: 200,
		zIndex: index + 1,
		minimized: false,
		settingsJson: '{}'
	}))
});

interface Instance {
	id: string;
	moduleId: string;
	title: string;
	x: number;
	y: number;
	width: number;
	height: number;
	zIndex: number;
	settingsJson: string;
}

const isInstance = (value: unknown): value is Instance =>
	isRecord(value) && typeof value.id === 'string' && typeof value.moduleId === 'string';

describe('a profile saved before the Deck and the Library got an id in streamline.*, in the real app', () => {
	let dataDir: string;
	let app: RunningApp | undefined;
	let windowsBefore: Instance[];

	const rpc = <T>(command: string, args: object = {}) =>
		app!.inspect.call<T>('rpc', { command, args });

	const instancesOf = (layout: unknown): Instance[] => {
		assert.ok(isRecord(layout) && Array.isArray(layout.instances));
		return layout.instances.filter(isInstance);
	};

	const start = async () => {
		app = await startApp({ environment: ENVIRONMENT, dataDir });
		await waitUntil(
			'the menu bar',
			async () => (await app!.ui.text('[role="menubar"]')).includes('Help'),
			SHELL_TIMEOUT_MS
		);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start();
			windowsBefore = instancesOf(await rpc('layout_active'));
			assert.equal(windowsBefore.length, 4);
			await app!.stop();
			const database = new DatabaseSync(path.join(dataDir, 'streamline.db'));
			database.exec(PROFILE_BEFORE_MODULE_IDS);
			database.close();
			await start();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	const shownWindows = () =>
		app!.ui.executeScript<{ title: string; hasModule: boolean }[]>(
			`return [...document.querySelectorAll(arguments[0])].map((section) => ({
				title: section.getAttribute('aria-label'),
				hasModule: arguments[1].some((marker) => section.querySelector(marker) !== null)
			}));`,
			WINDOWS,
			MODULE_MARKERS
		);

	it('opens every window with its module in it, and the window of an unknown module with none', async () => {
		const windows = await waitUntil(
			'the five windows',
			async () => {
				const found = await shownWindows();
				return found.length === 5 && found;
			},
			SHELL_TIMEOUT_MS
		);

		assert.deepEqual(windows.map(({ title }) => title).sort(), [
			'Deck: A',
			'Encoders',
			'Library',
			'Local Output',
			'acme.thing: Plugin'
		]);
		assert.deepEqual(
			windows
				.filter(({ hasModule }) => hasModule)
				.map(({ title }) => title)
				.sort(),
			['Deck: A', 'Library', 'Local Output']
		);
	});

	it('has the new module ids in the layout, and the places and settings of the windows as they were', async () => {
		const windows = instancesOf(await rpc('layout_active'));

		assert.deepEqual(windows.map(({ moduleId }) => moduleId).sort(), [
			'acme.thing',
			'streamline.deck',
			'streamline.encoders',
			'streamline.library',
			'streamline.local-output'
		]);
		assert.deepEqual(
			windows.filter(({ moduleId }) => moduleId !== 'acme.thing'),
			windowsBefore
		);
		const plugin = windows.find(({ moduleId }) => moduleId === 'acme.thing');
		assert.equal(plugin?.settingsJson, '{"keep":"me"}');
		assert.equal(plugin?.x, 900);
	});

	it('has the window defaults under the new ids', async () => {
		assert.deepEqual(await rpc('window_defaults'), {
			'streamline.library': '{"compactView":true}',
			'streamline.deck': '{"tips":false}',
			'streamline.encoders': '{"showMeters":false}'
		});
	});

	it('keeps the layout named "deck" and its windows, with the new ids', async () => {
		const layout = await rpc<unknown>('layout_load', { layoutId: 'deck' });

		assert.ok(isRecord(layout));
		assert.equal(layout.name, 'deck');
		assert.deepEqual(
			instancesOf(layout).map(({ id, moduleId, title }) => ({ id, moduleId, title })),
			[{ id: 'deck', moduleId: 'streamline.deck', title: 'deck' }]
		);
	});

	it('backed the database up before it renamed anything', () => {
		assert.ok(existsSync(path.join(dataDir, 'streamline.db.v5.bak')));
	});

	it('exports the layout with the new ids, and imports an export of an older app with them too', async () => {
		const active = await rpc<unknown>('layout_active');
		assert.ok(isRecord(active) && typeof active.id === 'string');

		const exported: unknown = JSON.parse(
			await rpc<string>('layout_export', { layoutId: active.id })
		);
		const imported = await rpc<unknown>('layout_import', { json: OLDER_EXPORT });

		assert.ok(
			instancesOf(exported).every(({ moduleId }) => moduleId !== 'deck' && moduleId !== 'library')
		);
		assert.ok(isRecord(imported));
		assert.equal(imported.name, 'deck');
		assert.deepEqual(
			instancesOf(imported).map(({ moduleId }) => moduleId),
			['streamline.deck', 'streamline.library', 'streamline.encoders', 'acme.thing']
		);
	});
});
