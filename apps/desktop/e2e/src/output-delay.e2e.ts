import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced, dialogsOf } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { canRunSoundServer, OUTPUT_NAME, SoundServer } from './sound-server.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The app looks for a lost output after 1, 2, 4 and 8 s, and at once when it is in the list again. */
const RETURN_TIMEOUT_MS = 20_000;
const NORMAL_WINDOW = { width: 1280, height: 800 };
const SMALL_WINDOW = { width: 320, height: 240 };
const HEADPHONES = 'streamline-e2e-headphones';
const FIRST = 'output-first';
const SECOND = 'output-second';
const DIALOG = dialogsOf(SECOND);
const SLIDER = `${DIALOG} input[type="range"]`;
const FIELD = `${DIALOG} input[type="number"]`;
const FORM = `${DIALOG} form`;
const ERROR = `${FORM} [role="alert"]`;
const QUESTION = `${DIALOG}:has(button + button):not(:has(form))`;

const ENGLISH = {
	environment: { LANGUAGE: 'en', LC_ALL: 'en_US.UTF-8' },
	gear: 'Settings',
	error: 'Enter a whole number from 0 to 500.',
	notSaved: "Couldn't save the delay. Try again.",
	save: 'Save',
	cancel: 'Cancel'
};
const DUTCH = {
	environment: { LANGUAGE: 'nl', LC_ALL: 'nl_NL.UTF-8' },
	gear: 'Instellingen',
	error: 'Vul een heel getal van 0 tot en met 500 in.',
	notSaved: 'De vertraging is niet opgeslagen. Probeer het opnieuw.',
	save: 'Opslaan',
	cancel: 'Annuleren'
};
type Language = typeof ENGLISH;
type Place = { tag: string; x: number; y: number; width: number; height: number };

const outputWindow = (id: string, x: number, deviceId: string) => ({
	id,
	moduleId: 'streamline.local-output',
	title: id,
	x,
	y: 40,
	width: 420,
	height: 160,
	zIndex: 1,
	minimized: false,
	settingsJson: JSON.stringify({ deviceId: `pipewire:${deviceId}` })
});

const hasSoundServer = await canRunSoundServer();

/** The devices are the ones of a private sound server, so they play for nobody. */
describe('the delay of a Local Output', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let app: RunningApp;
	let dataDir: string;
	let language: Language;

	const rpc = <T>(command: string, args: object = {}) =>
		app.inspect.call<T>('rpc', { command, args });
	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const has = (selector: string) =>
		run<boolean>(`return document.querySelector(arguments[0]) !== null;`, selector);
	const hasFocus = (selector: string) =>
		run<boolean>(`return document.activeElement?.matches(arguments[0]) === true;`, selector);

	const start = async (chosen: Language) => {
		language = chosen;
		const environment = { ...soundServer.appEnvironment, ...language.environment };
		app = await startApp({ environment, dataDir });
		await app.ui.resizeWindow(NORMAL_WINDOW.width, NORMAL_WINDOW.height);
	};

	const shown = async () => {
		const gear = `[data-window-id="${SECOND}"] button[title="${language.gear}"]`;
		await waitUntil('the windows', () => has(gear), SHELL_TIMEOUT_MS);
		await ignoreFocusLossOfTheSystem(app);
	};

	const output = async (windowId: string): Promise<Record<string, unknown>> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const found = entries.find((entry) => isRecord(entry) && entry.instance === windowId);
		return isRecord(found) && isRecord(found.state) ? found.state : {};
	};
	const delays = async () => [(await output(FIRST)).delayMs, (await output(SECOND)).delayMs];

	const waitForStatus = (windowId: string, status: string) =>
		waitUntil(
			`${windowId} to be ${status}`,
			async () => (await output(windowId)).status === status,
			RETURN_TIMEOUT_MS
		);

	const delaysInLayout = async () => {
		const layout = await rpc<unknown>('layout_active');
		assert.ok(isRecord(layout) && Array.isArray(layout.instances));
		const windows = layout.instances.filter(isRecord);
		return windows.map(({ settingsJson }) => JSON.parse(String(settingsJson)) as unknown);
	};

	const openDialog = async () => {
		await app.ui.click(`[data-window-id="${SECOND}"] button[title="${language.gear}"]`);
		await waitUntil('the focus on the slider', () => hasFocus(SLIDER));
		await dialogsArePlaced(app.ui);
	};
	const dialogIsGone = () => waitUntil('the dialog to go', async () => !(await has(DIALOG)));

	const clickButton = (name: string) =>
		run<null>(
			`[...document.querySelectorAll(arguments[0] + ' button')]
				.find((button) => button.textContent.trim() === arguments[1]).click();
			return null;`,
			DIALOG,
			name
		);

	const values = () =>
		run<[string, string]>(
			`return arguments[0].map((selector) => document.querySelector(selector).value);`,
			[SLIDER, FIELD]
		);

	/** Where every part is of what this selector finds first. An error is as high as its own words. */
	const places = (selector: string) =>
		run<Place[]>(
			`const root = document.querySelector(arguments[0]);
			return [root, ...root.querySelectorAll('*:not(option, [role="alert"])')].map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				return { tag: element.tagName, x, y, width, height };
			});`,
			selector
		);

	/** The same for the delay page, however far it is scrolled. */
	const placesInForm = async () => {
		const [, ...parts] = await places(FORM);
		return parts.map((part) => ({ ...part, y: part.y - parts[0]!.y }));
	};

	const isInView = (selector: string) =>
		run<boolean>(
			`const element = document.querySelector(arguments[0]);
			const { x, y, width, height } = element.getBoundingClientRect();
			return [y + 1, y + height - 1].every((edge) =>
				element.contains(document.elementFromPoint(x + width / 2, edge)));`,
			selector
		);

	/** Whether the number field and the message are low enough together for the part that scrolls. */
	const fitTogether = () =>
		run<boolean>(
			`const [field, error, form] = [...arguments].map((selector) => document.querySelector(selector));
			let scroller = form;
			while (scroller && scroller.scrollHeight <= scroller.clientHeight) {
				scroller = scroller.parentElement;
			}
			const top = parseFloat(getComputedStyle(scroller ?? form).scrollPaddingTop) || 0;
			const height = error.getBoundingClientRect().bottom - field.getBoundingClientRect().top;
			return !scroller || height <= scroller.clientHeight - top;`,
			FIELD,
			ERROR,
			FORM
		);

	/** The message comes into view after Enter in the number field, and moves no more after that. */
	const assertEnterShows = async (message: string) => {
		await run(`document.querySelector(arguments[0]).focus(); return null;`, FIELD);
		const before = await placesInForm();

		await app.ui.press(KEYS.enter);

		await waitUntil(message, async () => (await app.ui.text(ERROR)) === message);
		await dialogsArePlaced(app.ui);
		assert.ok(await isInView(ERROR), `"${message}" is in view`);
		if (await fitTogether()) assert.ok(await isInView(FIELD), `so is the field of "${message}"`);
		assert.deepEqual(await placesInForm(), before);
		const shown = await places(DIALOG);
		await app.ui.press(KEYS.enter);
		await dialogsArePlaced(app.ui);
		assert.deepEqual(await places(DIALOG), shown);
	};

	/** Has the page hear that the delay isn't saved, without the app. */
	const failToSave = (fails: boolean) =>
		run(
			`window.realFetch ??= window.fetch;
			const refuse = () =>
				Promise.resolve(Response.json({ kind: 'noEngine' }, { headers: { 'Tauri-Response': 'error' } }));
			window.fetch = (url, ...rest) =>
				arguments[0] && String(url).endsWith('output_set_delay')
					? refuse()
					: window.realFetch(url, ...rest);
			return null;`,
			fails
		);

	const resizeApp = async ({ width, height }: { width: number; height: number }) => {
		await app.ui.resizeWindow(width, height);
		await waitUntil(`the window to be ${width} by ${height}`, () =>
			run<boolean>(
				`return window.innerWidth === arguments[0] && window.innerHeight === arguments[1];`,
				width,
				height
			)
		);
		await dialogsArePlaced(app.ui);
	};

	before(
		async () => {
			soundServer = await SoundServer.start();
			await soundServer.addOutput(HEADPHONES);
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start(ENGLISH);
			await rpc('layout_save', {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [outputWindow(FIRST, 20, OUTPUT_NAME), outputWindow(SECOND, 460, HEADPHONES)]
				}
			});
			await app.ui.reload();
			await shown();
			for (const windowId of [FIRST, SECOND]) await waitForStatus(windowId, 'open');
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
		if (dataDir) await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	afterEach(async () => {
		if (await has(DIALOG)) {
			await clickButton(language.cancel);
			await dialogIsGone();
		}
	});

	it('is 0 at first, and Cancel keeps it also after the slider moved', async () => {
		const window = await places(`[data-window-id="${SECOND}"]`);
		await openDialog();
		assert.deepEqual(await values(), ['0', '0']);
		const before = await places(DIALOG);

		for (let step = 1; step <= 3; step += 1) await app.ui.press(KEYS.right);

		assert.deepEqual(await values(), ['3', '3']);
		assert.deepEqual(await places(DIALOG), before);
		await clickButton(language.cancel);
		await dialogIsGone();
		assert.deepEqual(await delays(), [0, 0]);
		assert.deepEqual(await places(`[data-window-id="${SECOND}"]`), window);
		await openDialog();
		assert.deepEqual(await values(), ['0', '0']);
	});

	it('is saved with its own window only', async () => {
		await openDialog();
		await app.ui.press(KEYS.tab);
		assert.ok(await hasFocus(FIELD));
		await app.ui.typeOver('120');
		assert.deepEqual(await values(), ['120', '120']);

		await app.ui.press(KEYS.enter);

		await dialogIsGone();
		assert.deepEqual(await delays(), [0, 120]);
		await waitUntil('the delay in the layout', async () => {
			assert.deepEqual(await delaysInLayout(), [
				{ deviceId: `pipewire:${OUTPUT_NAME}` },
				{ deviceId: `pipewire:${HEADPHONES}`, delayMs: 120 }
			]);
			return true;
		});
	});

	it('asks before Escape loses a change', async () => {
		await openDialog();
		await app.ui.press(KEYS.right);

		await app.ui.press(KEYS.escape);

		await waitUntil('the question', () => has(QUESTION));
		await app.ui.press(KEYS.escape);
		await waitUntil('the question to go', async () => !(await has(QUESTION)));
		assert.deepEqual(await values(), ['121', '121']);
	});

	it('stays when its device goes and comes back', async () => {
		await soundServer.remove(HEADPHONES);
		await waitForStatus(SECOND, 'missing');
		assert.deepEqual(await delays(), [0, 120]);

		await soundServer.addOutput(HEADPHONES);

		await waitForStatus(SECOND, 'open');
		assert.deepEqual(await delays(), [0, 120]);
	});

	/** Runs again after the restart, in the other language. */
	const fitsAtEverySize = async () => {
		await openDialog();
		try {
			for (const size of [NORMAL_WINDOW, SMALL_WINDOW]) {
				await resizeApp(size);
				await run(`document.querySelector(arguments[0]).focus(); return null;`, FIELD);
				await app.ui.typeOver('999');
				const placesNow = size === NORMAL_WINDOW ? () => places(DIALOG) : placesInForm;
				const before = await placesNow();

				await app.ui.press(KEYS.enter);

				await waitUntil(language.error, async () => (await app.ui.text(ERROR)) === language.error);
				assert.deepEqual(await placesNow(), before);
				assert.ok(await has(DIALOG));
				const form = await run<Record<string, number>>(
					`const { scrollWidth, clientWidth, scrollHeight, clientHeight } =
						document.querySelector(arguments[0]);
					return { scrollWidth, clientWidth, scrollHeight, clientHeight };`,
					FORM
				);
				assert.equal(form.scrollWidth, form.clientWidth, `at ${size.width}: nothing sticks out`);
				// A wide font can need more lines in the small one, and then it scrolls.
				if (size === NORMAL_WINDOW) assert.equal(form.scrollHeight, form.clientHeight);
				await app.ui.typeOver('7');
				assert.equal(await app.ui.text(ERROR), '');
			}
			for (const name of [language.cancel, language.save]) {
				await app.ui.press(KEYS.tab);
				const focused = `return document.activeElement.textContent.trim();`;
				assert.equal(await run<string>(focused), name);
				const isInView = await run<boolean>(
					`const { x, y, width, height } = document.activeElement.getBoundingClientRect();
					const at = document.elementFromPoint(x + width / 2, y + height / 2);
					return document.activeElement.contains(at);`
				);
				assert.ok(isInView, `${name} is in view`);
			}
		} finally {
			await resizeApp(NORMAL_WINDOW);
		}
	};

	/** Runs again after the restart, in the other language. */
	const saysItInView = async () => {
		await openDialog();
		try {
			await resizeApp(SMALL_WINDOW);
			await run(`document.querySelector(arguments[0]).focus(); return null;`, FIELD);
			await app.ui.typeOver('501');
			await assertEnterShows(language.error);

			await app.ui.typeOver('7');
			await run(`document.querySelector(arguments[0]).scrollIntoView(); return null;`, FORM);
			assert.ok(!(await isInView(ERROR)));
			await failToSave(true);
			await assertEnterShows(language.notSaved);
		} finally {
			await failToSave(false);
			await resizeApp(NORMAL_WINDOW);
		}
	};

	it('says what is wrong without moving anything, at every size', fitsAtEverySize);

	it('brings what is wrong into view in a small window', saysItInView);

	it('stays after a restart, and fits in Dutch too', async () => {
		await app.stop();
		await start(DUTCH);
		await shown();
		await waitForStatus(SECOND, 'open');

		assert.deepEqual(await delays(), [0, 120]);
		await openDialog();
		assert.deepEqual(await values(), ['120', '120']);
		await clickButton(language.cancel);
		await dialogIsGone();
		await fitsAtEverySize();
		await clickButton(language.cancel);
		await dialogIsGone();
		await saysItInView();
	});

	it('goes along with a switch to another layout and back', async () => {
		await rpc('layout_save', {
			layout: {
				id: 'other',
				name: 'Other',
				isActive: false,
				createdAt: 0,
				updatedAt: 0,
				instances: [outputWindow('output-third', 20, HEADPHONES)]
			}
		});
		await rpc('layout_switch', { layoutId: 'other' });
		await waitForStatus('output-third', 'open');
		assert.equal((await output('output-third')).delayMs, 0);

		await rpc('layout_switch', { layoutId: 'main' });

		await waitForStatus(SECOND, 'open');
		assert.deepEqual(await delays(), [0, 120]);
	});
});
