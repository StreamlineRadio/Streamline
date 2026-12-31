import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { decodePng } from './ink.ts';
import { packModule, SETTINGS_OF_EVERY_KIND } from './module-package.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
const PLUGIN = 'com.example.settings';
const LONG_TEXT = 'A text that is too long for every list. '.repeat(5);
/** The right end of a list, with the arrow, in CSS px. */
const ARROW_WIDTH = 26;

const moduleWindow = (id: string, x: number, width: number, moduleId = `streamline.${id}`) => ({
	id,
	moduleId,
	title: id,
	x,
	y: 20,
	width,
	height: 420,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

describe('a long text in a drop-down list', { skip: process.platform !== 'linux' }, () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Gives the place of the list before and after. */
	const showLongText = async (selector: string) => {
		await waitUntil(selector, () =>
			run<boolean>('return !!document.querySelector(arguments[0]);', selector)
		);
		return run<number[][]>(
			`const list = document.querySelector(arguments[0]);
			list.disabled = false;
			list.parentElement.classList.remove('invisible');
			const place = () => {
				const { x, y, width, height } = list.getBoundingClientRect();
				return [x, y, width, height];
			};
			const before = place();
			list.selectedOptions[0].textContent = arguments[1];
			return [before, place()];`,
			selector,
			LONG_TEXT
		);
	};

	/** What is painted of the list, on the left and where the arrow is. */
	const paintedList = async (selector: string) => {
		const width = await run<number>(
			'return document.querySelector(arguments[0]).getBoundingClientRect().width;',
			selector
		);
		const picture = decodePng(await app.ui.screenshot(selector));
		const arrowStart = Math.round(picture.width * (1 - ARROW_WIDTH / width));
		const columns = (from: number, to: number) =>
			Array.from({ length: picture.height }, (_, row) => {
				const start = row * picture.width;
				return picture.pixels
					.subarray((start + from) * picture.channels, (start + to) * picture.channels)
					.toString('hex');
			}).join();
		return { text: columns(0, arrowStart), arrow: columns(arrowStart, picture.width) };
	};

	const assertEndsBeforeTheArrow = async (selector: string) => {
		const [placeBefore, placeAfter] = await showLongText(selector);
		assert.deepEqual(placeAfter, placeBefore);
		const withText = await paintedList(selector);
		await run(
			`document.querySelector(arguments[0]).style.color = 'transparent';
			return null;`,
			selector
		);
		const withoutText = await paintedList(selector);

		assert.ok(withText.text !== withoutText.text, 'the list shows no text');
		assert.ok(withText.arrow === withoutText.arrow, 'the text is under the arrow');
	};

	const openDialog = async (opener: string) => {
		await waitUntil(opener, () =>
			run<boolean>('return !!document.querySelector(arguments[0]);', opener)
		);
		await app.ui.click(opener);
		await dialogsArePlaced(app.ui);
	};

	const closeDialog = async () => {
		await app.ui.press(KEYS.escape);
		await waitUntil('the dialog to close', () =>
			run<boolean>(`return document.querySelector('[role="dialog"]') === null;`)
		);
	};

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			const packageFile = path.join(app.dataDir, `${PLUGIN}.slplugin`);
			await writeFile(
				packageFile,
				packModule(
					PLUGIN,
					{ 'index.js': 'export const mount = () => {};' },
					{ settings: SETTINGS_OF_EVERY_KIND }
				)
			);
			await app.inspect.call('load_module', { path: packageFile });
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'main',
						name: 'Main',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [
							moduleWindow('library', 20, 440),
							moduleWindow('encoders', 480, 380),
							moduleWindow('plugin', 880, 300, PLUGIN)
						]
					}
				}
			});
			await app.ui.resizeWindow(1280, 800);
			await app.ui.reload();
			await waitUntil(
				'the windows',
				() => run<boolean>(`return document.querySelectorAll('[data-window-id]').length === 3;`),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(() => app?.stop());

	it('ends before the arrow beside the search field of the Library', () =>
		assertEndsBeforeTheArrow('[data-window-id="library"] select'));

	it('ends before the arrow in the settings of a module', async () => {
		await openDialog('[data-window-id="plugin"] button[title="Settings"]');
		await assertEndsBeforeTheArrow('[role="dialog"] select');
		await closeDialog();
	});

	it('ends before the arrow in the dialog of an encoder', async () => {
		await openDialog('[data-window-id="encoders"] button[title="Add encoder"]');
		await assertEndsBeforeTheArrow('[role="dialog"] select');
		await closeDialog();
	});
});
