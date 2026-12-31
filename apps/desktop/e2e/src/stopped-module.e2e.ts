import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { packModule } from './module-package.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const JINGLES = 'com.example.jingles';
/** Every text that comes with the button "Load again", by its key in the messages of the app. */
const TEXTS = [
	'module_crashed',
	'module_hung',
	'module_flooded',
	'module_suspected',
	'module_changed',
	'module_load_failed',
	'module_untested'
];
const ARROW_DOWN = '\uE015';
const LANGUAGES = ['en', 'nl'];
/**
 * The smallest that the user can make a window, one as low in which the buttons just don't fit beside
 * each other at their usual size, and one with room for every text.
 */
const SMALL = { id: 'small', x: 16, y: 16, width: 200, height: 150 };
const LOW = { id: 'low', x: 16, y: 280, width: 312, height: 150 };
const ROOMY = { id: 'roomy', x: 250, y: 16, width: 420, height: 240 };

const moduleWindow = (place: typeof SMALL, index: number) => ({
	...place,
	moduleId: JINGLES,
	title: '',
	zIndex: index + 1,
	minimized: false,
	settingsJson: '{}'
});

const scopeOf = (windowId: string) => `[data-window-id="${windowId}"]`;

interface Shown {
	/** From the edges of what is under the title bar to the text and to the buttons. */
	above: number;
	below: number;
	between: number;
	areButtonsInside: boolean;
	/** Nothing is over the middle of a button. */
	areButtonsOnTop: boolean;
	areButtonsOnOneRow: boolean;
	/** No label is longer than its button. */
	doLabelsFit: boolean;
	visibleLines: number;
	hasMoreText: boolean;
	scrollBarWidth: number;
	/** Once the text is scrolled all the way, its last line is in sight. */
	reachesTheEnd: boolean;
}

describe('the window of a module that was stopped', () => {
	let app: RunningApp;
	let messages: Record<string, Record<string, string>>;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Puts the text and the labels of the two buttons in the window, and measures them. */
	const show = (windowId: string, language: string, key: string) =>
		run<Shown>(
			`const root = document.querySelector(arguments[0]);
			const status = root.querySelector('[role="status"]');
			const place = root.querySelector('.absolute.inset-0');
			const buttons = [...place.querySelectorAll('button')];
			status.textContent = arguments[1];
			arguments[2].forEach((label, index) => (buttons[index].textContent = label));
			let scroller = status;
			while (scroller !== root && !/auto|scroll/.test(getComputedStyle(scroller).overflowY)) {
				scroller = scroller.parentElement;
			}
			scroller.scrollTop = 0;
			const content = place.getBoundingClientRect();
			const places = buttons.map((button) => button.getBoundingClientRect());
			const textAt = status.getBoundingClientRect();
			const shown = {
				above: textAt.top - content.top,
				below: content.bottom - Math.max(...places.map(({ bottom }) => bottom)),
				between: Math.min(...places.map(({ top }) => top)) - textAt.bottom,
				areButtonsInside: places.every(
					({ top, bottom, left, right }) =>
						top >= content.top && bottom <= content.bottom &&
						left >= content.left && right <= content.right
				),
				areButtonsOnTop: places.every(
					({ x, y, width, height }, index) =>
						document.elementFromPoint(x + width / 2, y + height / 2) === buttons[index]
				),
				areButtonsOnOneRow: places.every(
					({ top, height }) => top === places[0].top && height === places[0].height
				),
				doLabelsFit: buttons.every(
					({ scrollWidth, clientWidth, scrollHeight, clientHeight }) =>
						scrollWidth <= clientWidth && scrollHeight <= clientHeight
				),
				visibleLines: scroller.clientHeight / parseFloat(getComputedStyle(status).lineHeight),
				hasMoreText: scroller.scrollHeight > scroller.clientHeight,
				scrollBarWidth: scroller.offsetWidth - scroller.clientWidth
			};
			scroller.scrollTop = scroller.scrollHeight;
			const range = document.createRange();
			range.selectNodeContents(status);
			const lastLine = [...range.getClientRects()].at(-1);
			shown.reachesTheEnd = lastLine.bottom <= scroller.getBoundingClientRect().bottom + 1;
			scroller.scrollTop = 0;
			return shown;`,
			scopeOf(windowId),
			messages[language][key],
			[messages[language].module_load_again, messages[language].plugin_remove_ask]
		);

	const isStopped = (windowId: string) =>
		run<boolean>(
			`return [...document.querySelectorAll(arguments[0] + ' button')].some(
				(button) => button.textContent.trim() === 'Load again'
			);`,
			scopeOf(windowId)
		);

	before(
		async () => {
			const texts = LANGUAGES.map(async (language) => {
				const file = new URL(`../../ui/messages/${language}.json`, import.meta.url);
				return [language, JSON.parse(await readFile(file, 'utf8')) as Record<string, string>];
			});
			messages = Object.fromEntries(await Promise.all(texts)) as typeof messages;
			app = await startApp({
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			const packageFile = path.join(app.dataDir, 'jingles.slplugin');
			const script = 'export const mount = () => {};';
			await writeFile(packageFile, packModule(JINGLES, { 'index.js': script }));
			await app.inspect.call('load_module', { path: packageFile });
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: [SMALL, LOW, ROOMY].map(moduleWindow)
					}
				}
			});
			await app.ui.reload();
			for (const { id } of [SMALL, LOW, ROOMY]) {
				await waitUntil(`the module in ${id}`, () =>
					run<boolean>(
						`return document.querySelector(arguments[0] + ' iframe:not(.invisible)') !== null;`,
						scopeOf(id)
					)
				);
				await app.inspect.call('crash_module', { windowId: id });
				await waitUntil(`${id} to stop`, () => isStopped(id));
			}
		},
		{ timeout: 120_000 }
	);

	after(() => app?.stop());

	it('keeps the buttons in sight below a line of text, and shows when there is more', async () => {
		for (const { id } of [SMALL, LOW]) {
			let longTexts = 0;
			for (const language of LANGUAGES) {
				for (const key of TEXTS) {
					const shown = await show(id, language, key);
					const what = `${id} ${language} ${key}: ${JSON.stringify(shown)}`;

					assert.ok(shown.areButtonsInside && shown.areButtonsOnTop, what);
					assert.ok(shown.areButtonsOnOneRow && shown.doLabelsFit, what);
					assert.ok(shown.visibleLines >= 1, what);
					assert.equal(shown.scrollBarWidth > 0, shown.hasMoreText, what);
					assert.ok(shown.reachesTheEnd, what);
					if (shown.hasMoreText) longTexts += 1;
				}
			}
			assert.ok(longTexts > 0, `a text that does not fit in ${id}`);
		}
	});

	it('has the text and the buttons in the middle when there is room', async () => {
		for (const language of LANGUAGES) {
			for (const key of TEXTS) {
				const shown = await show(ROOMY.id, language, key);
				const what = `${language} ${key}: ${JSON.stringify(shown)}`;

				assert.ok(Math.abs(shown.above - shown.below) <= 1, what);
				assert.equal(Math.round(shown.between), 12, what);
				assert.ok(shown.areButtonsOnOneRow && shown.doLabelsFit, what);
				assert.equal(shown.hasMoreText, false, what);
				assert.equal(shown.scrollBarWidth, 0, what);
			}
		}
	});

	it('scrolls the text with the keyboard', async () => {
		await show(SMALL.id, 'en', 'module_suspected');
		const status = `${scopeOf(SMALL.id)} [role="status"]`;
		await run('document.querySelector(arguments[0]).focus(); return null;', status);

		await app.ui.press(ARROW_DOWN);

		await waitUntil('the text to scroll', () =>
			run<boolean>('return document.querySelector(arguments[0]).scrollTop > 0;', status)
		);
	});

	it('loads the module again with a click in the smallest window', async () => {
		await show(SMALL.id, 'en', 'module_suspected');
		const button = await run<{ x: number; y: number }>(
			`const { x, y, width, height } = [...document.querySelectorAll(arguments[0] + ' button')]
				.find((candidate) => candidate.textContent.trim() === arguments[1])
				.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			scopeOf(SMALL.id),
			messages.en.module_load_again
		);

		await app.ui.clickAt(button);

		await waitUntil('the module to run again', async () => !(await isStopped(SMALL.id)));
	});
});
