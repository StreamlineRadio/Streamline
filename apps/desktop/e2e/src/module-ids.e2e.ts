import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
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

/** The database of the schema before the migration that renames the Deck and the Library. */
const SCHEMA_BEFORE_MODULE_IDS = new URL('../fixtures/schema-v5.sql', import.meta.url);

/**
 * What the app before the new module ids left behind: the Deck and the Library windows have their
 * old ids, a window of a module the app does not know sits in the layout, a layout is named "deck",
 * and the window defaults sit under the old ids.
 */
const PROFILE_BEFORE_MODULE_IDS = `
	INSERT INTO layouts (id, name, is_active, created_at, updated_at) VALUES
		('main', 'Default', 1, 1, 1),
		('deck', 'deck', 0, 1, 1);
	INSERT INTO module_instances (id, layout_id, module_id, title, x, y, width, height, z_index, settings_json)
		VALUES ('plugin-a', 'main', 'acme.thing', 'Plugin', 900, 20, 300, 200, 9, '{"keep":"me"}');
	INSERT INTO module_instances (id, layout_id, module_id, title, x, y, width, height, z_index, settings_json)
		VALUES ('deck', 'deck', 'deck', 'deck', 10, 10, 400, 300, 1, '{}');
	INSERT INTO settings (key, value) VALUES
		('windowDefaults.library', '{"compactView":true}'),
		('windowDefaults.deck', '{"tips":false}'),
		('windowDefaults.streamline.encoders', '{"showMeters":false}');
`;

/** The windows of the first-run layout of that app, with their old module ids. */
const WINDOWS_BEFORE = [
	{ id: 'deck-a', moduleId: 'deck', title: 'A', x: 16, y: 16, width: 480, height: 208 },
	{ id: 'library-a', moduleId: 'library', title: '', x: 512, y: 16, width: 472, height: 608 },
	{
		id: 'output-a',
		moduleId: 'streamline.local-output',
		title: '',
		x: 16,
		y: 240,
		width: 480,
		height: 168
	},
	{
		id: 'encoders-a',
		moduleId: 'streamline.encoders',
		title: '',
		x: 16,
		y: 424,
		width: 480,
		height: 200
	}
];

const NEW_MODULE_IDS: Record<string, string> = {
	deck: 'streamline.deck',
	library: 'streamline.library'
};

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
	minimized: boolean;
	settingsJson: string;
}

const isInstance = (value: unknown): value is Instance =>
	isRecord(value) && typeof value.id === 'string' && typeof value.moduleId === 'string';

describe('a profile saved before the Deck and the Library got an id in streamline.*, in the real app', () => {
	let dataDir: string;
	let app: RunningApp | undefined;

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
			const database = new DatabaseSync(path.join(dataDir, 'streamline.db'));
			database.exec(await readFile(SCHEMA_BEFORE_MODULE_IDS, 'utf8'));
			database.exec(PROFILE_BEFORE_MODULE_IDS);
			const insertWindow = database.prepare(
				`INSERT INTO module_instances (id, layout_id, module_id, title, x, y, width, height, z_index)
				VALUES (?, 'main', ?, ?, ?, ?, ?, ?, ?)`
			);
			WINDOWS_BEFORE.forEach(({ id, moduleId, title, x, y, width, height }, index) =>
				insertWindow.run(id, moduleId, title, x, y, width, height, index + 1)
			);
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
			'Local Output: no device',
			'acme.thing: Plugin'
		]);
		assert.deepEqual(
			windows
				.filter(({ hasModule }) => hasModule)
				.map(({ title }) => title)
				.sort(),
			['Deck: A', 'Library', 'Local Output: no device']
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
			WINDOWS_BEFORE.map((window, index) => ({
				...window,
				moduleId: NEW_MODULE_IDS[window.moduleId] ?? window.moduleId,
				zIndex: index + 1,
				minimized: false,
				settingsJson: '{}'
			}))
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
