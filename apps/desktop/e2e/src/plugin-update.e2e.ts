import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { dialogsOf, pressButtonIn } from './dialogs.ts';
import { assertNothingWentWrong, readStats } from './health.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packIdleModule, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const JINGLES = 'com.example.jingles';
const WORKER = 'com.example.worker';
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null', LC_ALL: 'C.UTF-8', LANGUAGE: 'en' };
const SETTINGS = `
[[settings]]
key = "text"
label = { en = "A text" }
type = "text"
maxLength = 20
default = "Hello"
`;
/** One of the app, and not that of a window. */
/** The top one: dialogs lie on each other, and those below are inert. */
const DIALOG = '[data-modal] [role="dialog"]:not([inert])';
const MENU_ITEM = '[role="menuitem"]';
const WINDOW = '[data-window-id="jingles-1"]';
const PLACEHOLDER = "This module isn't installed.";

type Place = { x: number; y: number; width: number; height: number };

describe('updating and removing a plugin', () => {
	let folder: string;
	let dataDir: string;
	let app: RunningApp;

	const file = (name: string) => path.join(folder, name);
	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object = {}) =>
		app.inspect.call<T>('rpc', { command, args });
	const start = async () => {
		app = await startApp({ environment: ENVIRONMENT, dataDir });
	};
	const drop = (name: string) =>
		app.inspect.call('drop_files', { paths: [file(name)], at: { x: 200, y: 200 } });
	const setOnAir = (onAir: boolean) => app.inspect.call('set_on_air', { encoderId: 'main', onAir });

	const textOf = (selector: string) =>
		run<string>(`return document.querySelector(arguments[0])?.innerText ?? '';`, selector);
	const dialogSays = (text: string, timeoutMs?: number) =>
		waitUntil(
			`the window with "${text}"`,
			async () => {
				const shown = await textOf(DIALOG);
				return shown.includes(text) && shown;
			},
			timeoutMs
		);
	const dialogIsGone = () =>
		waitUntil('the window to close', async () => (await textOf(DIALOG)) === '');
	/** Presses the button of the dialog, or whatever else has that selector, that shows this text. */
	const press = (label: string, selector = `${DIALOG} button`) =>
		waitUntil(`${label} at ${selector}`, () =>
			run<boolean>(
				`const found = [...document.querySelectorAll(arguments[1])].findLast(
					(candidate) => candidate.innerText.trim() === arguments[0] && candidate.checkVisibility({ visibilityProperty: true })
				);
				found?.click();
				return !!found;`,
				label,
				selector
			)
		);
	/** The button does nothing until the user can have seen the question. */
	const confirm = async (label: string) => {
		await sleep(700);
		await press(label);
	};
	const placesOf = (selector: string) =>
		run<Place[]>(
			`return [...document.querySelectorAll(arguments[0])].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			});`,
			selector
		);
	const dialogPlaces = () =>
		placesOf(`${DIALOG}, ${DIALOG} :is(dl, dt, dd, button, label, [role="group"])`);
	const inPage = async <T>(action: () => Promise<T>) => {
		await app.ui.switchToFrame(`${WINDOW} iframe`);
		try {
			return await action();
		} finally {
			await app.ui.switchToFrame(null);
		}
	};
	const pageIsOf = (version: string) =>
		waitUntil(`the page of ${version}`, async () => {
			try {
				return (await inPage(() => app.ui.text('output'))) === `the jingles of ${version}`;
			} catch {
				return false;
			}
		});
	const copies = async () => {
		const names = await readdir(path.join(dataDir, 'plugins'));
		return names.filter((name) => name !== 'drop-in');
	};
	const settingsJson = async () => {
		const layout = await rpc<{ instances: { id: string; settingsJson: string }[] }>(
			'layout_active'
		);
		return layout.instances.find(({ id }) => id === 'jingles-1')?.settingsJson;
	};
	const deckPlays = () =>
		app.inspect.call('wait_for', {
			instance: 'deck',
			interface: 'streamline:deck@1',
			field: 'isPlaying',
			equals: true,
			timeoutMs: 10_000
		});
	const update = async (name: string, label: string, version: string) => {
		await drop(name);
		await dialogSays('Do you want to');
		await confirm(label);
		await dialogSays(`You have version ${version} now.`, COMPILE_TIMEOUT_MS);
		await press('Close');
		await dialogIsGone();
		await pageIsOf(version);
	};
	const openList = async () => {
		await press('Settings', MENU_ITEM);
		await press('Plugins…', MENU_ITEM);
		return dialogSays('Part of Streamline');
	};
	/** The list is back after the question. */
	const closeList = async () => {
		await dialogSays('Part of Streamline');
		await press('Close');
		await dialogIsGone();
	};
	const chooseToRemove = async (moduleId: string) => {
		await openList();
		await app.ui.click(`[data-control="remove ${moduleId}"] button`);
		return dialogSays('Do you want to remove this plugin?');
	};
	const install = async (name: string, done: string) => {
		await drop(name);
		await dialogSays('Installing a plugin is at your own risk.');
		await confirm('Install');
		await dialogSays(done, COMPILE_TIMEOUT_MS);
		await press('Close');
		await dialogIsGone();
	};
	const installJingles = (name: string) => install(name, 'The plugin is installed.');

	before(
		async () => {
			folder = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-plugins-'));
			dataDir = path.join(folder, 'data');
			await mkdir(path.join(dataDir, 'plugins', 'drop-in'), { recursive: true });
			const pack = (version: string, options: Parameters<typeof packModule>[2] = {}) => {
				const script = `const VERSION = '${version}';\n${moduleScript('versioned')}`;
				const always = { name: 'Jingles', version, settings: SETTINGS };
				return packModule(JINGLES, { 'index.js': script }, { ...always, ...options });
			};
			await writeFile(file('jingles-1.slplugin'), pack('1.0.0'));
			await writeFile(file('jingles-2.slplugin'), pack('2.0.0'));
			await writeFile(file('jingles-of-carol.slplugin'), pack('2.0.0', { author: 'Carol' }));
			await writeFile(
				file('jingles-3.slplugin'),
				pack('3.0.0', { controls: ['com.example.nobody:notes@1'] })
			);
			const shorter = SETTINGS.replace('maxLength = 20', 'maxLength = 5');
			await writeFile(file('jingles-4.slplugin'), pack('4.0.0', { settings: shorter }));
			await writeFile(path.join(dataDir, 'plugins', 'drop-in', 'j.slplugin'), pack('1.0.0'));
			await writeFile(file('worker.slplugin'), packIdleModule(WORKER, 'Worker'));
			await writeFile(file('song.wav'), silentWav(120));
			await start();
			await installJingles('jingles-1.slplugin');
			const jingles = {
				id: 'jingles-1',
				moduleId: JINGLES,
				title: '',
				x: 40,
				y: 60,
				width: 420,
				height: 240,
				zIndex: 1,
				minimized: false,
				settingsJson: '{"text":"Mine"}'
			};
			const deck = { ...jingles, id: 'deck', moduleId: 'streamline.deck', x: 500, height: 260 };
			await rpc('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [jingles, { ...deck, settingsJson: '{}' }]
				}
			});
			await app.ui.reload();
			await pageIsOf('1.0.0');
		},
		{ timeout: 180_000 }
	);

	after(async () => {
		await app?.stop();
		if (folder) await rm(folder, { recursive: true, force: true });
	});

	it('updates a plugin in its open window, with a question of it open, while a deck plays on air', async () => {
		const questionOfIt = '[data-dialog-of="jingles-1"] [role="dialog"]';
		await app.inspect.call('drop_files', { paths: [file('song.wav')] });
		await rpc('deck_load_file', { deckId: 'deck', path: file('song.wav'), playNow: true });
		await deckPlays();
		await setOnAir(true);
		await inPage(() => app.ui.click('button'));
		await waitUntil('its question', async () => (await textOf(questionOfIt)).includes('Really?'));
		const windowBefore = await placesOf(`${WINDOW}, [data-window-id="deck"]`);

		await drop('jingles-2.slplugin');
		const asked = await dialogSays('Do you want to update it to version 2.0.0?');
		assert.match(asked, /You have version 1\.0\.0 of this plugin\./);
		assert.match(asked, /You are on air\. The stream and the decks go on/);
		assert.match(asked, /at your own risk/);
		assert.equal(await run('return document.activeElement.innerText.trim();'), 'Cancel');
		const whileAsked = await dialogPlaces();

		await confirm('Update');
		await dialogSays('You have version 2.0.0 now.', COMPILE_TIMEOUT_MS);

		assert.deepEqual(await dialogPlaces(), whileAsked);
		await press('Close');
		await dialogIsGone();
		await pageIsOf('2.0.0');
		assert.equal(await textOf(questionOfIt), '');
		assert.deepEqual(await placesOf(`${WINDOW}, [data-window-id="deck"]`), windowBefore);
		assert.equal(await settingsJson(), '{"text":"Mine"}');
		assert.equal((await copies()).length, 1);
		await deckPlays();
		assertNothingWentWrong((await readStats(app.inspect)).health);
		await setOnAir(false);
	});

	it('keeps the version that runs when another one does not, and says why', async () => {
		await drop('jingles-3.slplugin');
		await dialogSays('update it to version 3.0.0?');
		await confirm('Update');

		await dialogSays(
			"Version 3.0.0 doesn't run here, so you keep version 2.0.0.",
			COMPILE_TIMEOUT_MS
		);

		assert.match(await textOf(DIALOG), /It needs another plugin/);
		for (const keys of [[KEYS.tab], [KEYS.shift, KEYS.tab]]) {
			for (let presses = 1; presses <= 5; presses++) {
				await app.ui.press(...keys);
				const inDialog = 'return document.activeElement.closest(arguments[0]) !== null;';
				assert.ok(await run<boolean>(inDialog, DIALOG), `Tab left the window at press ${presses}`);
			}
		}
		await press('Close');
		await dialogIsGone();
		await pageIsOf('2.0.0');
		assert.equal((await copies()).length, 1);
	});

	it('goes back to an older version, and has that one after a restart', async () => {
		await drop('jingles-1.slplugin');
		const asked = await dialogSays('Do you want to downgrade it to version 1.0.0?');
		assert.match(asked, /may break on settings that version 2\.0\.0 saved\./);
		await press('Cancel');
		await dialogIsGone();
		await pageIsOf('2.0.0');

		await update('jingles-1.slplugin', 'Downgrade', '1.0.0');
		await app.stop();
		await start();

		await pageIsOf('1.0.0');
		assert.equal((await copies()).length, 1);
	});

	it('updates one whose settings are open, and then does not save a text that is too long by now', async () => {
		const settingsOfIt = dialogsOf('jingles-1');
		const settingsSay = (text: string) =>
			waitUntil(text, async () => (await textOf(settingsOfIt)).includes(text));
		const field = () =>
			run<{ value: string; isWrong: boolean }>(
				`const field = document.querySelector(arguments[0] + ' input');
				return { value: field.value, isWrong: field.getAttribute('aria-invalid') === 'true' };`,
				settingsOfIt
			);
		await app.ui.click(`${WINDOW} button[title="Settings"]`);
		await settingsSay('A text');
		await app.ui.click(`${settingsOfIt} input`);
		await app.ui.typeOver('Long text');

		await drop('jingles-4.slplugin');
		await dialogSays('update it to version 4.0.0?');
		await confirm('Update');
		await dialogSays('You have version 4.0.0 now.', COMPILE_TIMEOUT_MS);
		await press('Close');
		await dialogIsGone();

		await settingsSay('Use at most 5 characters.');
		assert.deepEqual(await field(), { value: 'Long text', isWrong: true });
		await pressButtonIn(app.ui, settingsOfIt, 'Save');
		await sleep(300);
		assert.deepEqual(await field(), { value: 'Long text', isWrong: true });
		assert.equal(await settingsJson(), '{"text":"Mine"}');
		await pressButtonIn(app.ui, settingsOfIt, 'Cancel');
		await waitUntil('them to close', async () => (await textOf(settingsOfIt)) === '');
		await update('jingles-1.slplugin', 'Downgrade', '1.0.0');
	});

	it('updates one that is turned off, says that it still is, and has the new version once it is on', async () => {
		await rpc('module_set_enabled', { moduleId: JINGLES, enabled: false });
		await drop('jingles-2.slplugin');
		await dialogSays('update it to version 2.0.0?');
		await confirm('Update');

		const done = await dialogSays('You have version 2.0.0 now.');

		assert.match(done, /The plugin is still turned off\./);
		assert.ok(!done.includes('The button below'));
		await press('Close');
		await dialogIsGone();
		await rpc('module_set_enabled', { moduleId: JINGLES, enabled: true });
		await pageIsOf('2.0.0');
	});

	it('has the question about removing one in view, however small the window is', async (test) => {
		await app.ui.resizeWindow(800, 300);
		test.after(() => app.ui.resizeWindow(1280, 800));

		await chooseToRemove(JINGLES);

		// The browser scrolls to what has the focus a moment later.
		await sleep(300);
		assert.deepEqual(
			await run(
				`const dialog = document.querySelector(arguments[0]);
				return [dialog.scrollTop, dialog.scrollHeight > dialog.clientHeight];`,
				DIALOG
			),
			[0, true]
		);
		await press('Cancel');
		await closeList();
	});

	it('removes a plugin, whose window waits in its place until it is installed again', async () => {
		const windowBefore = await placesOf(WINDOW);
		const asked = await chooseToRemove(JINGLES);
		assert.match(asked, /Its windows stay where they are, with nothing in them\./);
		assert.equal(await run('return document.activeElement.innerText.trim();'), 'Cancel');

		await press('Remove');

		await closeList();
		await waitUntil('the empty window', async () => (await textOf(WINDOW)).includes(PLACEHOLDER));
		assert.deepEqual(await placesOf(WINDOW), windowBefore);
		assert.deepEqual(await copies(), []);
		assert.match(await textOf('body'), /Jingles\u2069 is removed\./);

		await installJingles('jingles-2.slplugin');
		await pageIsOf('2.0.0');
		assert.equal(await settingsJson(), '{"text":"Mine"}');
	});

	it('says whose settings a plugin of another maker gets, also after a restart', async () => {
		await chooseToRemove(JINGLES);
		await press('Remove');
		await closeList();
		await app.stop();
		await start();

		await drop('jingles-of-carol.slplugin');
		const asked = await dialogSays('at your own risk');
		assert.match(asked, /That one was from \u2068E2E\u2069\. This one is from \u2068Carol\u2069,/);
		await press('Cancel');
		await dialogIsGone();

		await drop('jingles-2.slplugin');
		assert.doesNotMatch(await dialogSays('at your own risk'), /still has the settings/);
		await confirm('Install');
		await dialogSays('The plugin is installed.', COMPILE_TIMEOUT_MS);
		await press('Close');
		await dialogIsGone();
		await pageIsOf('2.0.0');
		assert.equal(await settingsJson(), '{"text":"Mine"}');
	});

	it('forgets the settings when the user wants that, also after a restart', async () => {
		await chooseToRemove(JINGLES);
		await app.ui.click(`${DIALOG} input[type="checkbox"]`);
		await press('Remove');
		await closeList();
		assert.equal(await settingsJson(), '{}');

		await app.stop();
		await start();

		await waitUntil('the empty window', async () => (await textOf(WINDOW)).includes(PLACEHOLDER));
		assert.match(await textOf(WINDOW), /Jingles/);
		await sleep(1500);
		assert.ok(!(await textOf('body')).includes('There is a new file in the plugin folder'));
		await drop('jingles-of-carol.slplugin');
		assert.doesNotMatch(await dialogSays('at your own risk'), /still has the settings/);
		await press('Cancel');
		await dialogIsGone();
	});

	it('removes a plugin without a window', async () => {
		// The question can only say that it works once it does.
		await install('worker.slplugin', 'It has no window and works in the background.');

		assert.match(
			await chooseToRemove(WORKER),
			/It works in the background now, and stops at once\./
		);

		await press('Remove');

		await dialogSays('You have no plugins installed.');
		assert.deepEqual(await copies(), []);
		await closeList();
	});

	it('shows all of its longest usual question, and keeps its buttons in place', async () => {
		const pack = (version: string, author: string, ui: Record<string, string> = {}) =>
			packModule(JINGLES, { 'index.js': '', ...ui }, { name: 'Jingles', version, author });
		await writeFile(file('jingles-of-alice.slplugin'), pack('2.0.0', 'Stichting Voorbeeldradio'));
		// Large, so the window still reads it when it opens.
		const padding = { 'padding.txt': 'x'.repeat(30_000_000) };
		await writeFile(
			file('jingles-of-bob.slplugin'),
			pack('1.0.0', 'Community Radio Example', padding)
		);
		await app.stop();
		const dutch = { ...ENVIRONMENT, LC_ALL: 'nl_NL.UTF-8', LANGUAGE: 'nl' };
		app = await startApp({ environment: dutch, dataDir });
		await drop('jingles-of-alice.slplugin');
		await dialogSays('op eigen risico');
		await confirm('Installeren');
		await dialogSays('De plugin is geïnstalleerd.', COMPILE_TIMEOUT_MS);
		await press('Sluiten');
		await dialogIsGone();
		await setOnAir(true);
		// Every state the window has, also those that are gone before a test can look.
		await run(
			`window.statesOfDialog = [];
			new MutationObserver(() => {
				const dialog = document.querySelector(arguments[0]);
				const buttons = dialog?.querySelectorAll('[data-scrolls-along] button') ?? [];
				if (buttons.length === 0) return;
				const places = [dialog, ...buttons, dialog.querySelector('dl')].map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [x, y, width, height];
				});
				window.statesOfDialog.push({ text: dialog.innerText, places: JSON.stringify(places) });
			}).observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });`,
			DIALOG
		);

		await drop('jingles-of-bob.slplugin');
		const asked = await dialogSays('Wil je die downgraden naar versie 1.0.0?');
		assert.match(asked, /Er wordt uitgezonden\./);
		assert.match(asked, /van een andere maker/);
		const overflow = await run<number[]>(
			`const box = document.querySelector(arguments[0] + ' [role="group"]');
			const body = box.parentElement;
			return [box.scrollHeight - box.clientHeight, body.scrollHeight - body.clientHeight];`,
			DIALOG
		);
		assert.deepEqual(overflow, [0, 0], 'the box of the question or the window scrolls');

		await confirm('Downgraden');
		await dialogSays('Je hebt nu versie 1.0.0.', COMPILE_TIMEOUT_MS);

		const states = await run<{ text: string; places: string }[]>('return window.statesOfDialog;');
		assert.ok(
			states.some(({ text }) => text.includes('Het bestand wordt gelezen')),
			'the window was not seen while it read the file'
		);
		assert.equal(new Set(states.map(({ places }) => places)).size, 1, 'something moved');
		await press('Sluiten');
		await dialogIsGone();
		await setOnAir(false);
	});
});
