import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { packIdleModule, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const DECK = 'streamline.deck';
const JINGLES = 'com.example.jingles';
const DROPPED = 'com.example.dropped';
const WORKER = 'com.example.worker';
// On Linux the app hands a folder to the first launcher that works. Stand-ins first on the PATH
// write down what they are asked to open, or fail while the `fail` file exists, so no file manager
// opens.
const OPENER_ON_LINUX_ONLY = { skip: process.platform !== 'linux' };
const LAUNCHERS = ['xdg-open', 'gio', 'gnome-open', 'kde-open6', 'kde-open5', 'kde-open'];
const openerDir = path.join(tmpdir(), `streamline-e2e-opener-${process.pid}`);
const openedFile = path.join(openerDir, 'opened.txt');
const failFile = path.join(openerDir, 'fail');
const ENVIRONMENT = {
	STREAMLINE_AUDIO_BACKEND: 'null',
	LC_ALL: 'C.UTF-8',
	LANGUAGE: 'en',
	PATH: `${openerDir}${path.delimiter}${process.env.PATH ?? ''}`
};
const NORMAL_WINDOW = { width: 1280, height: 800 };
const SMALL_WINDOW = { width: 320, height: 240 };
/** Too long for what is beside the switches. */
const MAKER = 'Alice Radio NL';
const DIALOG = '[data-modal] [role="dialog"]';
/** Dialogs lie on each other, and only the top one can be used. */
const TOP = `${DIALOG}:not([inert])`;
const LIST = `${DIALOG}:has([data-control])`;
const LIST_BELOW = `${LIST}[inert]`;
/** What scrolls in the list. */
const SCROLLER = `${LIST} [role="presentation"]:has(> div > section)`;
/** The messages of the app, without one that slides out: that is still in the page for a moment. */
const MESSAGE = '[data-toast-id]:not([inert])';
const CRASHED = 'This module crashed and has stopped.';
const WORKS_IN_BACKGROUND = 'It works in the background, without a window.';

type Place = { x: number; y: number; width: number; height: number };

/** The list of plugins: what is in it, and all that the user can do from there. */
describe('the list of plugins', () => {
	let dataDir: string;
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = <T>(command: string, args: object = {}) =>
		app.inspect.call<T>('rpc', { command, args });
	const crash = (windowId: string) => app.inspect.call('crash_module', { windowId });
	const textOf = (selector: string) =>
		run<string>(`return document.querySelector(arguments[0])?.innerText ?? '';`, selector);
	const says = (selector: string, text: string, timeoutMs?: number) =>
		waitUntil(
			`${text} in ${selector}`,
			async () => (await textOf(selector)).includes(text),
			timeoutMs
		);
	/** The name has Unicode isolates around it, which the test doesn't have to know. */
	const hasMessageOf = async (name: string) => {
		const messages = await run<string[]>(
			'return [...document.querySelectorAll(arguments[0])].map((message) => message.innerText);',
			MESSAGE
		);
		const stopped = new RegExp(`The plugin \\W*${name}\\W* has stopped\\.`);
		return messages.some((message) => stopped.test(message));
	};
	const saysThatItStopped = (name: string, isExpected: boolean) =>
		waitUntil(
			`the message on ${name} to ${isExpected ? 'come' : 'go'}`,
			async () => (await hasMessageOf(name)) === isExpected
		);
	const isThere = (selector: string) =>
		run<boolean>('return document.querySelector(arguments[0]) !== null;', selector);
	const inFocus = () =>
		run<string>(
			`const { activeElement } = document;
			return activeElement.closest('[data-control]')?.dataset.control ?? activeElement.innerText.trim();`
		);

	const placesOf = (selector: string) =>
		run<Place[]>(
			`return [...document.querySelectorAll(arguments[0])].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			});`,
			selector
		);
	/** Everything in the list that the user reads or presses. */
	const listPlaces = () =>
		placesOf(`${LIST}, ${LIST} :is(h2, h3, li, [role="status"], button, label)`);
	const scrollTo = (selector: string) =>
		run(
			`document.querySelector(arguments[0]).scrollIntoView({ block: 'nearest' }); return null;`,
			selector
		);
	/** All plugins have rows of one height, and the maker of a plugin is not cut off. */
	const showsTheMakerWhole = async () => {
		assert.ok(
			await run<boolean>(
				`const { clientWidth, scrollWidth } = document.querySelector(arguments[0]);
				return scrollWidth <= clientWidth;`,
				`${row(JINGLES)} [title="${MAKER}"]`
			),
			'the maker is cut off'
		);
		const [[jingles], [worker]] = [await placesOf(row(JINGLES)), await placesOf(row(WORKER))];
		assert.equal(jingles.height, worker.height);
	};
	const scrollListTo = (top: number) =>
		run(
			'document.querySelector(arguments[0]).scrollTop = arguments[1]; return null;',
			SCROLLER,
			top
		);
	/** How far the list is scrolled, and where its first row is then. */
	const whereTheListIs = async () => ({
		scrolled: await run<number>('return document.querySelector(arguments[0]).scrollTop;', SCROLLER),
		deck: await placesOf(row(DECK))
	});
	/** With the mouse, at the place where the user sees it. */
	const press = async (selector: string) => {
		await scrollTo(selector);
		const [{ x, y, width, height }] = await placesOf(selector);
		await app.ui.clickAt({ x: x + width / 2, y: y + height / 2 });
	};
	const control = (which: string, moduleId: string) =>
		`${LIST} [data-control="${which} ${moduleId}"]`;
	const toggle = (which: 'enabled' | 'hidden', moduleId: string) =>
		press(`${control(which, moduleId)} label`);
	const isOn = (which: 'enabled' | 'hidden', moduleId: string) =>
		run<boolean>(
			'return document.querySelector(arguments[0]).checked;',
			`${control(which, moduleId)} input`
		);
	const row = (moduleId: string) => `${LIST} li:has([data-control="enabled ${moduleId}"])`;
	const loadAgain = (moduleId: string) => `${LIST} button[data-control="load ${moduleId}"]`;
	const opened = async () =>
		(await readFile(openedFile, 'utf8').catch(() => '')).split('\n').filter(Boolean);
	const canLoadAgain = (moduleId: string) =>
		run<boolean>(
			'return document.querySelector(arguments[0]).checkVisibility({ visibilityProperty: true });',
			loadAgain(moduleId)
		);

	/** Presses the button with this text in the top dialog, or in what has another selector. */
	const pressButton = (label: string, selector = TOP) =>
		waitUntil(`${label} in ${selector}`, () =>
			run<boolean>(
				`const found = [...document.querySelectorAll(arguments[1] + ' button')].findLast(
					(button) => button.innerText.trim() === arguments[0] && button.checkVisibility({ visibilityProperty: true })
				);
				found?.click();
				return !!found;`,
				label,
				selector
			)
		);
	const openList = async () => {
		await app.ui.click('[data-testid="menu-settings"]');
		await app.ui.click('[data-testid="menu-settings-plugins"]');
		await listIsBack();
	};
	/** There, with nothing over it. */
	const listIsBack = async () => {
		await waitUntil('the list', () => isThere(`${LIST}:not([inert])`));
		await dialogsArePlaced(app.ui);
	};
	const closeList = async () => {
		await app.ui.press(KEYS.escape);
		await waitUntil('the list to close', async () => !(await isThere(DIALOG)));
	};
	const windowIsThere = (windowId: string, isExpected: boolean) =>
		waitUntil(
			`the window ${windowId} to ${isExpected ? 'show' : 'go'}`,
			async () => (await isThere(`[data-window-id="${windowId}"]`)) === isExpected
		);
	/** The dialog that came over the list, which stays where it was. */
	const comesOverTheList = async (text: string) => {
		await says(TOP, text);
		await dialogsArePlaced(app.ui);
		assert.ok(await isThere(LIST_BELOW));
	};
	/**
	 * From the files at the bottom of the list, which is there again afterwards. The button to
	 * install does nothing until the user can have seen the question.
	 */
	const installFromFolder = async (file: string, done: string, moduleId: string) => {
		const fileButton = `${LIST} button[data-control="file ${file}"]`;
		await waitUntil(`${file} in the list`, () => isThere(fileButton));
		// More than there is: the end of the list.
		await scrollListTo(10_000);
		const left = await whereTheListIs();
		assert.ok(left.scrolled > 0);
		const under = await placesOf(LIST);
		await app.ui.click(fileButton);
		await comesOverTheList('Installing a plugin is at your own risk.');
		await sleep(700);
		await pressButton('Install');
		await says(TOP, done, COMPILE_TIMEOUT_MS);
		// The list goes on under it, and has the plugin by now.
		await waitUntil('the row under the window', () => isThere(row(moduleId)));
		assert.deepEqual(await placesOf(LIST), under);
		await pressButton('Close');
		await listIsBack();
		await waitUntil('its file to go', async () => !(await isThere(fileButton)));
		assert.deepEqual(await whereTheListIs(), left);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			const dropIn = path.join(dataDir, 'plugins', 'drop-in');
			await mkdir(dropIn, { recursive: true });
			await mkdir(openerDir);
			const launcher = `#!/bin/sh\n[ -e '${failFile}' ] && exit 1\nprintf '%s\\n' "$1" >> '${openedFile}'\n`;
			for (const name of LAUNCHERS) {
				await writeFile(path.join(openerDir, name), launcher, { mode: 0o755 });
			}
			const page = `export const mount = (element) => (element.textContent = 'jingles');`;
			await writeFile(
				path.join(dropIn, 'jingles.slplugin'),
				packModule(
					JINGLES,
					{ 'index.js': page },
					{ name: 'Jingles', version: '1.4.0', author: MAKER }
				)
			);
			await writeFile(path.join(dropIn, 'worker.slplugin'), packIdleModule(WORKER, 'Worker'));
			await writeFile(
				path.join(dataDir, 'dropped.slplugin'),
				packModule(DROPPED, { 'index.js': page }, { name: 'Dropped' })
			);
			await writeFile(path.join(dataDir, 'song.wav'), silentWav(120));
			app = await startApp({ environment: ENVIRONMENT, dataDir });
			const moduleWindow = (id: string, moduleId: string, x: number) => ({
				id,
				moduleId,
				title: '',
				x,
				y: 60,
				width: 420,
				height: 260,
				zIndex: 1,
				minimized: false,
				settingsJson: '{}'
			});
			await rpc('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [moduleWindow('deck', DECK, 20), moduleWindow('jingles-1', JINGLES, 460)]
				}
			});
			await app.ui.reload();
			await windowIsThere('deck', true);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (dataDir) await rm(dataDir, { recursive: true, force: true });
		await rm(openerDir, { recursive: true, force: true });
	});

	it('installs what is in the plugin folder, one after the other, and is back each time', async () => {
		await openList();
		await says(LIST, 'You have no plugins installed.');
		await says(LIST, 'worker.slplugin');
		assert.equal(await inFocus(), 'Close');
		assert.match(await textOf(row(DECK)), /Deck\s+streamline\.deck\s+Version \d/);
		assert.match(await textOf(row(DECK)), /Running\./);
		assert.equal(await isThere(`${control('remove', DECK)} button`), false);

		// This one goes on after its window is closed.
		await installFromFolder(
			'worker.slplugin',
			'It has no window and works in the background.',
			WORKER
		);
		await says(row(WORKER), WORKS_IN_BACKGROUND, COMPILE_TIMEOUT_MS);
		assert.ok(await isThere(`${LIST} button[data-control="file jingles.slplugin"]`));
		// Its row comes above the other one, which moves down for it.
		await installFromFolder('jingles.slplugin', 'The plugin is installed.', JINGLES);
		await says(LIST, 'Jingles');
		// What comes with the app has no maker to name.
		assert.match(await textOf(row(JINGLES)), /Version 1\.4\.0\s+by \W*Alice Radio NL/);
		assert.doesNotMatch(await textOf(row(DECK)), /\bby\b/);
		await showsTheMakerWhole();

		await waitUntil('the files to go', async () => {
			return !(await textOf(LIST)).includes('not installed');
		});
		assert.equal(await inFocus(), 'Close');
	});

	it('hides a module and turns it off, while nothing in the list moves', async () => {
		await windowIsThere('jingles-1', true);
		await says(row(JINGLES), 'Running.');
		await scrollTo(row(JINGLES));
		const inList = await listPlaces();
		const windowBefore = await placesOf('[data-window-id="jingles-1"]');

		await toggle('hidden', JINGLES);
		await windowIsThere('jingles-1', false);
		await says(row(JINGLES), 'It runs on while its windows are hidden.');
		assert.deepEqual(await listPlaces(), inList);
		await toggle('hidden', JINGLES);
		await windowIsThere('jingles-1', true);

		await toggle('enabled', JINGLES);
		await windowIsThere('jingles-1', false);
		await says(row(JINGLES), 'Turned off. Its windows come back when you turn it on.');
		assert.deepEqual(await listPlaces(), inList);
		await toggle('hidden', JINGLES);
		assert.equal(await isOn('hidden', JINGLES), true);
		await toggle('enabled', JINGLES);
		await windowIsThere('jingles-1', true);
		await says(row(JINGLES), 'Running.');

		assert.deepEqual(await listPlaces(), inList);
		assert.deepEqual(await placesOf('[data-window-id="jingles-1"]'), windowBefore);
	});

	it('stays under the question about a deck that plays, which has the keys and the mouse', async () => {
		const question = 'A deck is playing. If you turn the Deck off, it stops at once.';
		const song = path.join(dataDir, 'song.wav');
		await app.inspect.call('drop_files', { paths: [song] });
		await rpc('deck_load_file', { deckId: 'deck', path: song, playNow: true });
		await app.inspect.call('wait_for', {
			instance: 'deck',
			interface: 'streamline:deck@1',
			field: 'isPlaying',
			equals: true,
			timeoutMs: 10_000
		});

		await scrollTo(row(DECK));
		const under = await listPlaces();

		await toggle('enabled', DECK);
		await comesOverTheList(question);
		assert.deepEqual(await listPlaces(), under);
		// Nothing of the list is where the mouse gets to it, and Tab stays in the question.
		assert.equal(
			await run(
				`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
				return document.elementFromPoint(x + width / 2, y + height / 2).closest(arguments[1]) !== null;`,
				`${control('hidden', DECK)} label`,
				LIST
			),
			false
		);
		for (let presses = 0; presses < 3; presses++) {
			await app.ui.press(KEYS.tab);
			assert.ok(await run('return document.activeElement.closest(arguments[0]) !== null;', TOP));
		}
		await app.ui.press(KEYS.escape);
		await listIsBack();
		assert.equal(await inFocus(), `enabled ${DECK}`);
		assert.deepEqual(await listPlaces(), under);
		await waitUntil('the switch to be on again', () => isOn('enabled', DECK));
		await windowIsThere('deck', true);

		await toggle('enabled', DECK);
		await says(TOP, question);
		await pressButton('Turn off');
		await listIsBack();
		await says(row(DECK), 'Turned off.');
		assert.equal(await isOn('enabled', DECK), false);
		await windowIsThere('deck', false);
		await toggle('enabled', DECK);
		await windowIsThere('deck', true);
	});

	it('says which plugins stopped and loads them again, while nothing in the list moves', async () => {
		await says(row(DECK), 'Running.');
		await scrollTo(row(WORKER));
		const inList = await listPlaces();

		for (const [moduleId, windowId, works] of [
			[WORKER, WORKER, WORKS_IN_BACKGROUND],
			[JINGLES, 'jingles-1', 'Running.']
		]) {
			assert.equal(await canLoadAgain(moduleId), false);
			await crash(windowId);
			await says(row(moduleId), CRASHED);
			assert.deepEqual(await listPlaces(), inList);

			await press(loadAgain(moduleId));

			await says(row(moduleId), works);
			assert.equal(await inFocus(), `enabled ${moduleId}`);
			assert.deepEqual(await listPlaces(), inList);
		}
		await closeList();
	});

	it('has the focus on the switch after a double-click on the button to load it again', async () => {
		await openList();
		await crash('jingles-1');
		await says(row(JINGLES), CRASHED);
		await scrollTo(loadAgain(JINGLES));
		const [{ x, y, width, height }] = await placesOf(loadAgain(JINGLES));
		const button = { x: x + width / 2, y: y + height / 2 };

		await app.ui.clickAt(button);
		await says(row(JINGLES), 'Running.');
		await app.ui.clickAt(button);

		assert.equal(await inFocus(), `enabled ${JINGLES}`);
		await closeList();
	});

	it('has a message for a plugin without a window that stopped, and none for one with a window', async () => {
		await crash('jingles-1');
		await says('[data-window-id="jingles-1"]', CRASHED);
		await crash(WORKER);
		await saysThatItStopped('Worker', true);
		assert.equal(await hasMessageOf('Jingles'), false);

		await pressButton('Load again', MESSAGE);

		await saysThatItStopped('Worker', false);
		await openList();
		await says(row(WORKER), WORKS_IN_BACKGROUND);
		await says(row(JINGLES), CRASHED);
		await closeList();
	});

	it('has a message for a plugin that stopped while its windows are hidden, until they are back', async () => {
		await openList();
		await press(loadAgain(JINGLES));
		await says(row(JINGLES), 'Running.');
		await toggle('hidden', JINGLES);
		await says(row(JINGLES), 'It runs on while its windows are hidden.');
		await crash('jingles-1');
		await saysThatItStopped('Jingles', true);
		await says(row(JINGLES), CRASHED);

		await toggle('hidden', JINGLES);
		await says('[data-window-id="jingles-1"]', CRASHED);
		await saysThatItStopped('Jingles', false);

		await toggle('hidden', JINGLES);
		await windowIsThere('jingles-1', false);
		await sleep(300);
		assert.equal(await hasMessageOf('Jingles'), false);
		await toggle('hidden', JINGLES);
		await press(loadAgain(JINGLES));
		await says(row(JINGLES), 'Running.');
		await closeList();
	});

	it('takes the message away when the plugin is turned off', async () => {
		await crash(WORKER);
		await saysThatItStopped('Worker', true);
		await openList();

		await toggle('enabled', WORKER);

		await saysThatItStopped('Worker', false);
		await toggle('enabled', WORKER);
		await says(row(WORKER), CRASHED);
		assert.equal(await hasMessageOf('Worker'), false);
		await press(loadAgain(WORKER));
		await says(row(WORKER), WORKS_IN_BACKGROUND);
		await closeList();
	});

	it(
		'opens the folder that a plugin has for its files, and makes it first when it is not there',
		OPENER_ON_LINUX_ONLY,
		async () => {
			const own = path.join(dataDir, 'plugin-data', JINGLES);
			await openList();
			assert.equal(await isThere(`${control('folder', DECK)} button`), false);
			// Every row keeps the room for it, so the switches of all rows are under each other.
			const columns = new Set<number>();
			for (const moduleId of [DECK, JINGLES, WORKER]) {
				columns.add((await placesOf(control('enabled', moduleId)))[0].x);
			}
			assert.equal(columns.size, 1);
			await scrollTo(row(JINGLES));
			const inList = await listPlaces();
			await assert.rejects(stat(own));

			await press(`${control('folder', JINGLES)} button`);

			await waitUntil('the file manager to get the folder', async () =>
				(await opened()).includes(own)
			);
			assert.ok((await stat(own)).isDirectory());
			assert.deepEqual(await opened(), [own]);
			assert.deepEqual(await listPlaces(), inList);

			await writeFile(failFile, '');
			try {
				await press(`${control('folder', JINGLES)} button`);
				await waitUntil('the warning about the folder', () =>
					run<boolean>(
						`return [...document.querySelectorAll(arguments[0])].some((message) =>
							/folder where \\W*Jingles\\W* keeps its files/.test(message.innerText)
						);`,
						MESSAGE
					)
				);
				assert.deepEqual(await listPlaces(), inList);
			} finally {
				await rm(failFile, { force: true });
			}
			// The warning would lie over the list of the next test.
			await run(
				`document.querySelectorAll(arguments[0] + ' button').forEach((button) => button.click());
				return null;`,
				MESSAGE
			);
			await waitUntil('the warning to go', async () => !(await isThere(MESSAGE)));
			await closeList();
		}
	);

	it('is usable in the smallest app, where Tab stays in it and shows where it is', async () => {
		await app.ui.resizeWindow(SMALL_WINDOW.width, SMALL_WINDOW.height);
		try {
			await openList();
			await showsTheMakerWhole();
			assert.deepEqual(
				await run(
					`return [...document.querySelectorAll(arguments[0] + ', ' + arguments[0] + ' *')]
						.filter((part) => !part.matches('.truncate, .sr-only') && part.scrollWidth > part.clientWidth + 1 && getComputedStyle(part).display !== 'inline')
						.map((part) => part.outerHTML.slice(0, 200));`,
					LIST
				),
				[]
			);
			const { height } = (await placesOf(`${control('enabled', DECK)} label > span:last-child`))[0];
			assert.ok(height < 30, `a label of one word is ${height} px high`);
			const controls = await run<number>(
				`return [...document.querySelectorAll(arguments[0] + ' :is(button, input)')]
					.filter((part) => part.checkVisibility({ visibilityProperty: true })).length;`,
				LIST
			);
			const seen = new Set<string>();
			for (let presses = 1; presses <= controls; presses++) {
				await app.ui.press(KEYS.tab);
				const stop = await run<{ html: string; isInView: boolean }>(
					`const { activeElement } = document;
					const shown = activeElement.closest('label') ?? activeElement;
					const { x, y, width, height } = shown.getBoundingClientRect();
					const there = document.elementFromPoint(x + Math.min(width, 20) / 2, y + height / 2);
					return {
						html: activeElement.outerHTML,
						isInView: activeElement.closest(arguments[0]) !== null && shown.contains(there)
					};`,
					LIST
				);
				assert.ok(stop.isInView, `after ${presses} times Tab: ${stop.html}`);
				seen.add(stop.html);
			}
			assert.equal(seen.size, controls);
			assert.equal(await inFocus(), 'Close');
			await closeList();
		} finally {
			await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
		}
	});

	it('stays under the question about removing a plugin, which one Escape closes alone', async () => {
		await openList();
		await scrollTo(control('remove', JINGLES));
		const under = await listPlaces();

		await press(`${control('remove', JINGLES)} button`);
		await comesOverTheList('Do you want to remove this plugin?');
		assert.deepEqual(await listPlaces(), under);
		await app.ui.press(KEYS.escape);

		await listIsBack();
		assert.equal(await inFocus(), `remove ${JINGLES}`);
		assert.deepEqual(await listPlaces(), under);
	});

	it('gets nothing of the second click of a double-click on the question over it', async () => {
		await press(`${control('remove', JINGLES)} button`);
		await comesOverTheList('Do you want to remove this plugin?');
		await run(
			`window.presses = [];
			window.reached = 0;
			addEventListener('mousedown', ({ detail }) => window.presses.push(detail), true);
			document.querySelector(arguments[0]).addEventListener('click', () => window.reached++, true);
			return null;`,
			LIST
		);
		const [{ x, y, width, height }] = await placesOf(`${TOP} [data-scrolls-along] button`);
		const cancel = { x: x + width / 2, y: y + height / 2 };

		await app.ui.doubleClick(cancel);

		await listIsBack();
		assert.deepEqual(await run('return window.presses;'), [1, 2]);
		// The second one came down on the list, which did nothing with it.
		assert.ok(
			await run(
				'return document.elementFromPoint(arguments[0], arguments[1]).closest(arguments[2]) !== null;',
				cancel.x,
				cancel.y,
				LIST
			)
		);
		assert.equal(await run('return window.reached;'), 0);
		assert.equal(await inFocus(), `remove ${JINGLES}`);
	});

	it('removes a plugin after the question, and is without it then', async () => {
		// Not at an end, where the length of the list decides.
		await scrollListTo(60);
		const left = await whereTheListIs();
		assert.equal(left.scrolled, 60);
		await press(`${control('remove', JINGLES)} button`);
		await comesOverTheList('Do you want to remove this plugin?');
		await pressButton('Remove');

		await listIsBack();
		assert.equal(await isThere(row(JINGLES)), false);
		assert.ok(await isThere(row(WORKER)));
		assert.equal(await inFocus(), 'Close');
		// Its file is still in the folder, so it can be installed again from here.
		await says(LIST, 'jingles.slplugin');
		assert.deepEqual(await whereTheListIs(), left);
		await closeList();
	});

	it('has the window for a dropped file over it, and goes along for the window of the plugin', async () => {
		await openList();
		await app.inspect.call('drop_files', {
			paths: [path.join(dataDir, 'dropped.slplugin')],
			at: { x: 200, y: 200 }
		});
		await comesOverTheList('Installing a plugin is at your own risk.');
		await sleep(700);
		await pressButton('Install');
		await says(TOP, 'It works in a window of its own.', COMPILE_TIMEOUT_MS);

		await pressButton('Open its window');

		await waitUntil('the dialogs to go', async () => !(await isThere(DIALOG)));
		await waitUntil('its window', () => isThere('section[aria-label="Dropped"]'));
	});
});
