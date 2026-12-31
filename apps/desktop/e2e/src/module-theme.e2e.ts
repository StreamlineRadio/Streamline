import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packModule } from './module-package.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const THEMED = 'com.example.themed';
/** The same module, with a file for Dutch that is no JSON. */
const BROKEN = 'com.example.broken';

const STYLE = `h1 { font-size: 18px }
p { color: var(--color-primary-300) }
button {
	padding: 6px 12px;
	border: 1px solid var(--color-primary-700);
	border-radius: 4px;
	color: var(--color-primary-100);
	background: var(--color-primary-800);
	font: inherit;
}`;
const ENGLISH = {
	title: 'Jingles',
	added: '{count} seconds added to {folder}',
	onlyInEnglish: 'Drop songs here',
	play: 'Play'
};
const DUTCH = {
	title: 'Deuntjes',
	added: '{count} seconden toegevoegd aan {folder}',
	play: 'Afspelen'
};

/** `--color-primary-100`, `-300` and `-800` of the app. */
const LIGHT = 'rgb(225, 235, 239)';
const MUTED = 'rgb(157, 186, 198)';
const DARK = 'rgb(40, 65, 76)';

const IN_ENGLISH = {
	lang: 'en',
	texts: [
		'Jingles',
		'1,234.5 seconds added to <b>Jingles</b>',
		'Drop songs here',
		'nowhere',
		'Play'
	]
};
const RUNS = [
	{ language: 'en', locale: 'en_US.UTF-8', themed: IN_ENGLISH, broken: IN_ENGLISH },
	{
		language: 'nl',
		locale: 'nl_NL.UTF-8',
		themed: {
			lang: 'nl',
			texts: [
				'Deuntjes',
				'1.234,5 seconden toegevoegd aan <b>Jingles</b>',
				'Drop songs here',
				'nowhere',
				'Afspelen'
			]
		},
		// Its numbers are still in the language of the app.
		broken: {
			lang: 'en',
			texts: IN_ENGLISH.texts.map((text) => text.replace('1,234.5', '1.234,5'))
		}
	}
];

interface Shown {
	mountedAt: number;
	colorAtMount: string;
	language: string;
	lang: string;
	texts: string[];
	line: { color: string };
	button: { color: string; backgroundColor: string };
}

const moduleWindow = (id: string, moduleId: string, x: number, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y: 16,
	width: 400,
	height: 260,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

for (const { language, locale, themed, broken } of RUNS) {
	describe(`the theme and the language of the app in a module, in ${language}`, () => {
		let dataDir: string;
		let app: RunningApp;

		const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

		/** Keeps what the module in each window told the window around it last. */
		const listenToModules = () =>
			run(
				`window.shownIn = {};
				window.addEventListener('message', ({ source, data }) => {
					const frame = [...document.querySelectorAll('iframe')].find(
						(candidate) => candidate.contentWindow === source
					);
					const windowId = frame?.closest('[data-window-id]').dataset.windowId;
					if (windowId && data.shown) window.shownIn[windowId] = data.shown;
				});
				return null;`
			);
		const shownIn = (windowId: string) =>
			waitUntil(
				`the module in ${windowId}`,
				() => run<Shown | null>('return window.shownIn[arguments[0]] ?? null;', windowId),
				COMPILE_TIMEOUT_MS
			);

		/** Gives variables of the theme other values, in the page that the test is in. */
		const changeTheme = (values: Record<string, string>) =>
			run(
				`for (const [name, value] of Object.entries(arguments[0])) {
					document.documentElement.style.setProperty(name, value);
				}
				return null;`,
				values
			);

		before(
			async () => {
				dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
				app = await startApp({
					dataDir,
					environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: language, LC_ALL: locale }
				});
				await waitUntil(
					'the menu bar',
					async () => (await app.ui.text('[role="menubar"]')).length > 0,
					SHELL_TIMEOUT_MS
				);
				const ui = {
					'index.js': moduleScript('themed'),
					'style.css': STYLE,
					'messages/en.json': JSON.stringify(ENGLISH)
				};
				for (const [moduleId, dutch] of [
					[THEMED, JSON.stringify(DUTCH)],
					[BROKEN, '{ "title": "Deuntjes",']
				]) {
					const packageFile = path.join(dataDir, `${moduleId}.slplugin`);
					await writeFile(packageFile, packModule(moduleId, { ...ui, 'messages/nl.json': dutch }));
					await app.inspect.call('load_module', { path: packageFile });
				}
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
								moduleWindow('themed-1', THEMED, 16, 1),
								moduleWindow('themed-2', THEMED, 432, 2),
								moduleWindow('broken-1', BROKEN, 848, 3)
							]
						}
					}
				});
				await app.ui.reload();
				await listenToModules();
				await shownIn('themed-1');
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
			await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
		});

		const testsIn = (windowId: string) => {
			it('is in the language of the app, and in English where the module has nothing else', async () => {
				const { language: told, lang, texts } = await shownIn(windowId);

				assert.equal(told, language);
				assert.deepEqual({ lang, texts }, themed);
			});

			it('has the colours of the app from its mount on', async () => {
				const { colorAtMount, line, button } = await shownIn(windowId);

				assert.equal(colorAtMount, LIGHT);
				assert.equal(line.color, MUTED);
				assert.deepEqual(button, { color: LIGHT, backgroundColor: DARK });
			});

			it('gets other colours when the theme changes, without a new page', async () => {
				const before = await shownIn(windowId);

				await changeTheme({ '--color-primary-800': 'rgb(250, 240, 230)' });
				await changeTheme({ '--color-primary-100': 'rgb(1, 2, 3)' });

				await waitUntil('the new colours', async () => {
					const { button } = await shownIn(windowId);
					return button.color === 'rgb(1, 2, 3)' && button.backgroundColor === 'rgb(250, 240, 230)';
				});
				const now = await shownIn(windowId);
				assert.equal(now.mountedAt, before.mountedAt);
				assert.equal(now.line.color, MUTED);
			});
		};

		it('is in English when the file of its language is broken, and still loads', async () => {
			const { lang, texts } = await shownIn('broken-1');

			assert.deepEqual({ lang, texts }, broken);
		});

		describe('docked', () => testsIn('themed-1'));

		describe('popped out', () => {
			let mainWindow: string;

			before(async () => {
				[mainWindow] = await app.ui.windows();
				await app.inspect.call('pop_out_module', { instanceId: 'themed-2', moduleId: THEMED });
				const ownWindow = await waitUntil('its window', async () =>
					(await app.ui.windows()).find((handle) => handle !== mainWindow)
				);
				await app.ui.switchToWindow(ownWindow);
				await waitUntil('its page', () =>
					run<boolean>(`return document.readyState === 'complete';`)
				);
				await listenToModules();
			});

			after(() => app.ui.switchToWindow(mainWindow));

			testsIn('themed-2');
		});
	});
}
