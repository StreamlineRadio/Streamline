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
/** The smallest that the user can make a window, and one with room for every text. */
const SMALL = { id: 'small', x: 16, y: 16, width: 200, height: 150 };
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
	/** From the edges of what is under the title bar to the text and to the button. */
	above: number;
	below: number;
	between: number;
	isButtonInside: boolean;
	/** Nothing is over the middle of the button. */
	isButtonOnTop: boolean;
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

	/** Puts the text and the label of the button in the window, and measures them. */
	const show = (windowId: string, text: string, label: string) =>
		run<Shown>(
			`const root = document.querySelector(arguments[0]);
			const status = root.querySelector('[role="status"]');
			const button = [...root.querySelectorAll('button')].at(-1);
			status.textContent = arguments[1];
			button.textContent = arguments[2];
			let scroller = status;
			while (scroller !== root && !/auto|scroll/.test(getComputedStyle(scroller).overflowY)) {
				scroller = scroller.parentElement;
			}
			scroller.scrollTop = 0;
			const content = root.querySelector('.absolute.inset-0').getBoundingClientRect();
			const buttonAt = button.getBoundingClientRect();
			const textAt = status.getBoundingClientRect();
			const middle = document.elementFromPoint(
				buttonAt.x + buttonAt.width / 2,
				buttonAt.y + buttonAt.height / 2
			);
			const shown = {
				above: textAt.top - content.top,
				below: content.bottom - buttonAt.bottom,
				between: buttonAt.top - textAt.bottom,
				isButtonInside:
					buttonAt.top >= content.top && buttonAt.bottom <= content.bottom &&
					buttonAt.left >= content.left && buttonAt.right <= content.right,
				isButtonOnTop: middle === button,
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
			text,
			label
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
						instances: [SMALL, ROOMY].map(moduleWindow)
					}
				}
			});
			await app.ui.reload();
			for (const { id } of [SMALL, ROOMY]) {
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

	it('keeps the button in sight, and shows when there is more text', async () => {
		let longTexts = 0;
		for (const language of LANGUAGES) {
			for (const key of TEXTS) {
				const { [key]: text, module_load_again: label } = messages[language];
				const shown = await show(SMALL.id, text, label);
				const what = `${language} ${key}: ${JSON.stringify(shown)}`;

				assert.ok(shown.isButtonInside && shown.isButtonOnTop, what);
				assert.ok(shown.visibleLines >= 1, what);
				assert.equal(shown.scrollBarWidth > 0, shown.hasMoreText, what);
				assert.ok(shown.reachesTheEnd, what);
				if (shown.hasMoreText) longTexts += 1;
			}
		}
		assert.ok(longTexts > 0, 'a text that does not fit');
	});

	it('has the text and the button in the middle when there is room', async () => {
		for (const language of LANGUAGES) {
			for (const key of TEXTS) {
				const { [key]: text, module_load_again: label } = messages[language];
				const shown = await show(ROOMY.id, text, label);
				const what = `${language} ${key}: ${JSON.stringify(shown)}`;

				assert.ok(Math.abs(shown.above - shown.below) <= 1, what);
				assert.equal(Math.round(shown.between), 12, what);
				assert.equal(shown.hasMoreText, false, what);
				assert.equal(shown.scrollBarWidth, 0, what);
			}
		}
	});

	it('scrolls the text with the keyboard', async () => {
		await show(SMALL.id, messages.en.module_suspected, 'Load again');
		const status = `${scopeOf(SMALL.id)} [role="status"]`;
		await run('document.querySelector(arguments[0]).focus(); return null;', status);

		await app.ui.press(ARROW_DOWN);

		await waitUntil('the text to scroll', () =>
			run<boolean>('return document.querySelector(arguments[0]).scrollTop > 0;', status)
		);
	});

	it('loads the module again with a click in the smallest window', async () => {
		await show(SMALL.id, messages.en.module_suspected, 'Load again');
		const button = await run<{ x: number; y: number }>(
			`const { x, y, width, height } = [...document.querySelectorAll(arguments[0] + ' button')]
				.at(-1).getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			scopeOf(SMALL.id)
		);

		await app.ui.clickAt(button);

		await waitUntil('the module to run again', async () => !(await isStopped(SMALL.id)));
	});
});
