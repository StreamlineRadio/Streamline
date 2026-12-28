import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { launchAgain, startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { packBackgroundModule, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const JINGLES = 'com.example.jingles';
const SCRIPT = `export const mount = (element) => (element.textContent = 'the jingles');`;
const TITLE = 'Install a plugin';
const TOAST = 'There is a new file in the plugin folder';
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null', LC_ALL: 'C.UTF-8', LANGUAGE: 'en' };
const TRUST_TITLE = 'Only install plugins you fully trust';
const SMALL_WINDOW = { width: 320, height: 240 };
/** What the window of a plugin that is new says, and its button to install. */
const IN_LANGUAGE = {
	en: {
		environment: ENVIRONMENT,
		texts: [
			TRUST_TITLE,
			'Installing a plugin is at your own risk. A plugin can do almost everything that you can do on this computer',
			"Streamline doesn't check plugins"
		],
		install: 'Install',
		installed: 'The plugin is installed.'
	},
	nl: {
		environment: { ...ENVIRONMENT, LC_ALL: 'nl_NL.UTF-8', LANGUAGE: 'nl' },
		texts: [
			'Installeer alleen plugins die je volledig vertrouwt',
			'Een plugin installeren doe je op eigen risico. Een plugin kan bijna alles wat jij op deze computer kunt',
			'Streamline controleert plugins niet'
		],
		install: 'Installeren',
		installed: 'De plugin is geïnstalleerd.'
	}
};

type Place = { x: number; y: number; width: number; height: number };

/** Everything after the file picker of the system, which WebDriver can't reach. */
describe('installing a plugin', () => {
	let folder: string;
	let dataDir: string;
	let app: RunningApp;

	const file = (name: string) => path.join(folder, name);
	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const start = async (args: string[] = [], environment = ENVIRONMENT) => {
		app = await startApp({ environment, dataDir, args });
	};
	const drop = (...names: string[]) =>
		app.inspect.call('drop_files', { paths: names.map(file), at: { x: 200, y: 200 } });

	const dialogText = () =>
		run<string>(`return document.querySelector('[role="dialog"]')?.innerText ?? '';`);
	const dialogSays = (text: string, timeoutMs?: number) =>
		waitUntil(
			`the window with "${text}"`,
			async () => {
				const shown = await dialogText();
				return shown.includes(TITLE) && shown.includes(text) && shown;
			},
			timeoutMs
		);
	const dialogIsGone = () =>
		waitUntil('the window to close', async () => (await dialogText()) === '');
	/** Presses the button of the dialog, or of the app, that shows this text. */
	const press = async (label: string) =>
		waitUntil(`the button ${label}`, () =>
			run<boolean>(
				`const button = [...document.querySelectorAll('button')].findLast(
					(candidate) => candidate.innerText.trim() === arguments[0] && candidate.checkVisibility({ visibilityProperty: true })
				);
				button?.click();
				return !!button;`,
				label
			)
		);
	/** The button does nothing until the user can have seen the question. */
	const confirm = async () => {
		await sleep(700);
		await press('Install');
	};
	/** The dialog and all that has a place of its own in it. */
	const places = () =>
		run<Place[]>(
			`const dialog = document.querySelector('[role="dialog"]');
			return [dialog, ...dialog.querySelectorAll('dl, dt, dd, button, [role="group"]')].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { x, y, width, height };
			});`
		);
	const pageText = () => run<string>('return document.body.innerText;');
	/** Each version of a plugin has a copy with its own name, so a new one never writes over the old. */
	const isCopyOfJingles = (name: string) =>
		new RegExp(`^${JINGLES.replaceAll('.', '\\.')}_[0-9a-f]{16}\\.slplugin$`).test(name);
	const copies = async () => {
		const names = await readdir(path.join(dataDir, 'plugins')).catch(() => []);
		return names.filter((name) => name.endsWith('.slplugin'));
	};
	/** The page of a plugin is in frames of its own, so its text is only in there. */
	const pluginPageSays = async (text: string) => {
		await waitUntil('the page of the plugin', async () => {
			try {
				await app.ui.switchToFrame(`section[aria-label="${JINGLES}"] iframe`);
				return (await app.ui.text('body')).includes(text);
			} catch {
				return false;
			} finally {
				await app.ui.switchToFrame(null);
			}
		});
	};

	before(
		async () => {
			folder = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-plugins-'));
			dataDir = path.join(folder, 'data');
			const dropIn = path.join(dataDir, 'plugins', 'drop-in');
			await mkdir(dropIn, { recursive: true });
			const pack = (moduleId: string, version: string) =>
				packModule(moduleId, { 'index.js': SCRIPT }, { name: 'Jingles', version });
			await writeFile(path.join(dropIn, 'from-the-folder.slplugin'), pack(JINGLES, '1.0.0'));
			await writeFile(file('jingles.slplugin'), pack(JINGLES, '1.0.0'));
			await writeFile(file('next.slplugin'), pack('com.example.next', '1.0.0'));
			await writeFile(file('own-deck.slplugin'), pack('streamline.deck', '1.0.0'));
			await writeFile(file('damaged.slplugin'), 'not a zip');
			await writeFile(file('dropped-along.wav'), silentWav(1));
			await writeFile(
				file('background.slplugin'),
				packBackgroundModule('test.background', 'Worker')
			);
			for (const language of Object.keys(IN_LANGUAGE)) {
				await writeFile(
					file(`small-${language}.slplugin`),
					pack(`com.example.${language}`, '1.0.0')
				);
			}
			// What a crash leaves when it comes half way an install.
			await writeFile(path.join(dataDir, 'plugins', '.installing_1'), 'half');
			await start();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (folder) await rm(folder, { recursive: true, force: true });
	});

	it('gives one message for a new file in the plugin folder, whose button opens the window', async () => {
		await waitUntil('the message', async () => (await pageText()).includes(TOAST));
		assert.match(await pageText(), /from-the-folder\.slplugin/);

		await press('Install');

		await dialogSays(TRUST_TITLE);
		await waitUntil('the message to go', async () => !(await pageText()).includes(TOAST));
		await press('Cancel');
		await dialogIsGone();
		assert.deepEqual(await copies(), []);
	});

	it('adds a song that is dropped along with a plugin, also where the window then opens', async () => {
		const at = await run<{ x: number; y: number }>(
			`const { left, right } = document.querySelector('[data-folder-tree]')
				.closest('[data-window-id]').getBoundingClientRect();
			return { x: Math.min(Math.max(innerWidth / 2, left + 40), right - 40), y: innerHeight / 2 };`
		);

		await app.inspect.call('drop_files', {
			paths: [file('jingles.slplugin'), file('dropped-along.wav')],
			at
		});

		await dialogSays(TRUST_TITLE);
		assert.ok(
			await run<boolean>(
				`return !!document.elementFromPoint(arguments[0].x, arguments[0].y).closest('[role="dialog"]');`,
				at
			)
		);
		await waitUntil('the song', async () => (await pageText()).includes('dropped-along'));
		await press('Cancel');
		await dialogIsGone();
	});

	it('asks about a file that is dropped on the window, installs it, and opens its window', async () => {
		await drop('jingles.slplugin');
		const asked = await dialogSays(TRUST_TITLE);
		for (const text of ['Jingles', '1.0.0', JINGLES, 'jingles.slplugin']) {
			assert.ok(asked.includes(text), text);
		}
		const focused = await run<string>('return document.activeElement.innerText.trim();');
		assert.equal(focused, 'Cancel');
		const whileAsked = await places();

		await confirm();
		await dialogSays('It works in a window of its own.', COMPILE_TIMEOUT_MS);

		assert.deepEqual(await places(), whileAsked);
		const [copy, ...others] = await copies();
		assert.ok(isCopyOfJingles(copy), copy);
		assert.deepEqual(others, []);
		assert.deepEqual(
			await readFile(path.join(dataDir, 'plugins', copy)),
			await readFile(file('jingles.slplugin'))
		);
		await press('Open its window');
		await dialogIsGone();
		await pluginPageSays('the jingles');
	});

	it('says that it is installed already, also to a second launch with the file', async () => {
		const launch = await launchAgain(dataDir, ['jingles.slplugin'], folder);

		assert.equal(launch.exitCode, 0, launch.output);
		await dialogSays('This plugin is already installed.');
		await press('Close');
		await dialogIsGone();
	});

	it('does not take the second click of a double-click for a yes to the next plugin', async () => {
		await drop('jingles.slplugin', 'next.slplugin');
		await dialogSays('This plugin is already installed.');
		const [x, y] = await run<[number, number]>(
			`const { x, y, width, height } = [...document.querySelectorAll('[role="dialog"] button')]
				.at(-1).getBoundingClientRect();
			return [x + width / 2, y + height / 2];`
		);

		await app.ui.clickAt({ x, y });
		await dialogSays('com.example.next');
		await app.ui.clickAt({ x, y });
		await sleep(1000);

		await dialogSays(TRUST_TITLE);
		assert.equal((await copies()).length, 1);
		assert.equal(await run<string>('return document.activeElement.innerText.trim();'), 'Cancel');
		await press('Cancel');
		await dialogIsGone();
	});

	it('refuses what it can not install, one file at a time, and moves nothing meanwhile', async () => {
		await drop('jingles.slplugin', 'own-deck.slplugin', 'damaged.slplugin');
		await dialogSays('This plugin is already installed.');
		const first = await places();
		await press('Close');
		await dialogSays("This plugin says that it is a part of Streamline, and it isn't.");
		assert.deepEqual(await places(), first);
		await press('Close');
		await dialogSays("This isn't a plugin for Streamline, or the file is damaged.");
		assert.deepEqual(await places(), first);
		await press('Close');
		await dialogIsGone();
		assert.equal((await copies()).length, 1);
	});

	it('has the plugin after a restart, and no second message about the file in the folder', async () => {
		await app.stop();
		assert.ok(!(await readdir(path.join(dataDir, 'plugins'))).includes('.installing_1'));

		await start([file('background.slplugin')]);

		await dialogSays('Worker');
		await pluginPageSays('the jingles');
		assert.ok(!(await pageText()).includes(TOAST));
	});

	it('installs the file that the app was opened with, which works without a window', async () => {
		await confirm();

		const done = await dialogSays('works in the background', COMPILE_TIMEOUT_MS);

		assert.ok(!done.includes('Open its window'));
		await press('Close');
		await dialogIsGone();
	});

	for (const [language, words] of Object.entries(IN_LANGUAGE)) {
		it(`says it in the smallest app in ${language}, with buttons that stay in place and in reach`, async () => {
			const dialogHas = (text: string, timeoutMs?: number) =>
				waitUntil(
					`the window with "${text}"`,
					async () => (await dialogText()).includes(text),
					timeoutMs
				);
			await app.stop();
			await start([], words.environment);
			await app.ui.resizeWindow(SMALL_WINDOW.width, SMALL_WINDOW.height);
			await waitUntil('the small window', () =>
				run<boolean>('return innerWidth <= arguments[0];', SMALL_WINDOW.width)
			);

			await drop(`small-${language}.slplugin`);
			for (const text of words.texts) await dialogHas(text);
			await dialogsArePlaced(app.ui);

			// The window scrolls as a whole, and every control comes into view when it gets the focus.
			const seen = new Set<string>();
			for (let presses = 1; presses <= 4; presses++) {
				await app.ui.press(KEYS.tab);
				// The text is taller than the window, so for that any part of it counts.
				const stop = await run<{ html: string; isInView: boolean }>(
					`const { activeElement } = document;
					const { x, y, width, height } = activeElement.getBoundingClientRect();
					const top = Math.max(y, 0);
					const bottom = Math.min(y + height, innerHeight);
					const there = document.elementFromPoint(x + width / 2, (top + bottom) / 2);
					return { html: activeElement.outerHTML.slice(0, 200), isInView: activeElement.contains(there) };`
				);
				assert.ok(stop.isInView, `after ${presses} times Tab: ${stop.html}`);
				seen.add(stop.html);
			}
			assert.equal(seen.size, 4);

			await run(
				`const dialog = document.querySelector('[role="dialog"]');
				dialog.scrollTo(0, dialog.scrollHeight); return null;`
			);
			const whileAsked = await places();
			await sleep(700);
			await press(words.install);
			await dialogHas(words.installed, COMPILE_TIMEOUT_MS);
			assert.deepEqual(await places(), whileAsked);
		});
	}
});
