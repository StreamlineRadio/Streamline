import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { after, before, beforeEach, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { windowShowsDialog } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { fieldsWithoutValue, problemsOf, type Sent } from './sent-types.ts';
import { canRunSoundServer, OUTPUT_NAME, SoundServer } from './sound-server.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const INTERFACE = 'streamline:microphone@1';
const DESK = 'streamline-e2e-desk';
const HEADSET = 'streamline-e2e-headset';
const WINDOW = '[data-window-id="microphone-a"]';
const TALK = `${WINDOW} button[aria-label="Hold to talk"]`;
const STATUS = `${WINDOW} [data-testid="microphone-status"]`;
const CLEAR_OF_THE_WINDOW = { x: 900, y: 600 };

interface Microphone extends Record<string, unknown> {
	isLive: boolean;
	isLocked: boolean;
	status: string;
	inputDevice: { id: string | null; name: string | null };
	level?: { peak: number[]; rms: number[] };
}

interface Place {
	what: string;
	x: number;
	y: number;
	width: number;
	height: number;
}

const instance = (id: string, moduleId: string, place: object, settings: object = {}) => ({
	id,
	moduleId,
	title: '',
	...{ x: 16, y: 16, width: 320, height: 368, zIndex: 1, minimized: false },
	...place,
	settingsJson: JSON.stringify(settings)
});

/** Everything that the line under the list can say, in every language. */
const statusTexts = async (): Promise<string[]> => {
	const perLanguage = ['en', 'nl'].map(async (language) => {
		const file = new URL(
			`../../../../modules/microphone/messages/${language}.json`,
			import.meta.url
		);
		const messages = JSON.parse(await readFile(file, 'utf8')) as Record<string, string>;
		return Object.entries(messages)
			.filter(([key]) => /^microphone_(status_|unheard_|no_engine$)/.test(key))
			.map(([, text]) => text);
	});
	return (await Promise.all(perLanguage)).flat();
};

const hasSoundServer = await canRunSoundServer();

/** On a sound server of the test's own, whose microphones hear a tone. */
describe('the window of a microphone', { skip: !hasSoundServer }, () => {
	let soundServer: SoundServer;
	let app: RunningApp;
	const sent: Sent[] = [];

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = (command: string, args: object) => app.inspect.call('rpc', { command, args });

	const textOf = (selector: string) =>
		run<string>('return document.querySelector(arguments[0])?.textContent.trim() ?? "";', selector);

	const microphone = async (): Promise<Microphone | undefined> => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const entry = entries.find(
			(candidate) =>
				isRecord(candidate) &&
				candidate.interface === INTERFACE &&
				candidate.instance === 'microphone-a'
		);
		const state = isRecord(entry) ? (entry.state as Microphone) : undefined;
		// The live fields come a moment after the others.
		if (state?.level) sent.push({ type: `AppInterfaces['${INTERFACE}']['state']`, value: state });
		return state;
	};

	const waitForState = (expected: Partial<Microphone>) =>
		waitUntil(`the microphone to be ${JSON.stringify(expected)}`, async () => {
			assert.partialDeepStrictEqual(await microphone(), expected);
			return true;
		});

	const waitForStatus = (text: string) =>
		waitUntil(`the window to say "${text}"`, async () => {
			assert.equal(await textOf(STATUS), text);
			return true;
		});

	const middleOf = (selector: string) =>
		run<{ x: number; y: number }>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector
		);

	/** Everything in the window but the ring, which grows, the level, the icons and the words of its title. */
	const places = () =>
		run<Place[]>(
			`const root = document.querySelector(arguments[0]);
			const shown = [...root.querySelectorAll('*:not(option, svg, svg *, [data-title-text], [data-testid=microphone-level] *)')].filter(
				(element) => element.dataset.testid !== 'microphone-ping'
			);
			return shown.map((element) => {
				const { x, y, width, height } = element.getBoundingClientRect();
				const what = [element.tagName, element.className, element.textContent.trim()].join(' ');
				return { what, x, y, width, height };
			});`,
			WINDOW
		);

	const withoutWords = (shown: Place[]) =>
		shown.map(({ x, y, width, height }) => [x, y, width, height]);

	const assertNothingMoved = async (before: Place[]) => {
		const now = await places();
		assert.deepEqual(withoutWords(now), withoutWords(before), JSON.stringify(now));
	};

	const holdTheButton = async () => {
		const middle = await middleOf(TALK);
		await app.ui.drag(middle, middle, { hold: true });
		await waitForState({ isLive: true, isLocked: false });
	};

	const lock = async () => {
		await app.ui.clickAt(await middleOf(`${WINDOW} button[aria-label^="Stay live"]`));
		await waitForState({ isLive: true, isLocked: true });
	};

	const saveLayout = (id: string, instances: object[]) =>
		rpc('layout_save', {
			layout: { id, name: id, isActive: true, createdAt: 0, updatedAt: 0, instances }
		});

	const hasOutput = async () =>
		(await app.inspect.call<unknown[]>('store_dump')).some(
			(entry) => isRecord(entry) && entry.interface === 'streamline:local-output@1'
		);

	const showLayout = async (place: object = {}, settings: object = {}, others: object[] = []) => {
		const windows = [instance('microphone-a', 'streamline.microphone', place, settings), ...others];
		await saveLayout('main', windows);
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await waitUntil(
			'the window of the microphone',
			async () => (await textOf(STATUS)) !== '',
			SHELL_TIMEOUT_MS
		);
	};

	before(
		async () => {
			soundServer = await SoundServer.start();
			app = await startApp({ environment: { ...soundServer.appEnvironment, LANGUAGE: 'en' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			// The tone of the sound server stops for good when it went along with an output that closes, as
			// the one of a first run does here.
			await saveLayout('other', []);
			await waitUntil('no output', async () => !(await hasOutput()));
			await soundServer.addMicrophone(DESK);
		},
		{ timeout: 120_000 }
	);

	beforeEach(async () => {
		await showLayout({}, { deviceId: `pipewire:${DESK}` });
		await waitForState({ isLive: false, status: 'open' });
		await waitForStatus('Off air.');
	});

	after(async () => {
		await app?.stop();
		await soundServer?.stop();
	});

	it('is live while the button is held, and moves nothing', async () => {
		const before = await places();

		await holdTheButton();
		await waitForStatus('Live while you hold the button.');
		await assertNothingMoved(before);

		await app.ui.release();
		await waitForState({ isLive: false });
		await waitForStatus('Off air.');
		await assertNothingMoved(before);
	});

	it('hears what the microphone records, also off air', async () => {
		const state = await waitUntil('a level', async () => {
			const now = await microphone();
			return now?.level && now.level.peak[0] > 0 ? now : undefined;
		});

		assert.equal(state.isLive, false);
	});

	it('goes off air when the button is let go of elsewhere in the app', async () => {
		await app.ui.drag(await middleOf(TALK), CLEAR_OF_THE_WINDOW, { hold: true });
		await waitForState({ isLive: true });

		await app.ui.release();

		await waitForState({ isLive: false });
	});

	it('goes off air when the app loses the focus while the button is held', async () => {
		await holdTheButton();

		await run(`window.dispatchEvent(new Event('blur')); return null;`);

		await waitForState({ isLive: false });
		await app.ui.release();
	});

	it('stays live with the lock, over a click elsewhere, until the lock is off', async () => {
		const before = await places();
		await lock();
		await waitForStatus('Live until you click "Locked".');
		await assertNothingMoved(before);

		await app.ui.clickAt(CLEAR_OF_THE_WINDOW);
		await run(`window.dispatchEvent(new Event('blur')); return null;`);
		assert.equal((await microphone())?.isLive, true);

		await app.ui.clickAt(await middleOf(`${WINDOW} button[aria-label="Go off air"]`));
		await waitForState({ isLive: false, isLocked: false });
	});

	it('is off air after a reload of the page', async () => {
		await lock();

		await app.ui.reload();

		await waitForState({ isLive: false, isLocked: false });
	});

	it('is off air after another layout, and stays so when its own one is back', async () => {
		await lock();

		await rpc('layout_switch', { layoutId: 'other' });
		await waitUntil('no microphone', async () => (await microphone()) === undefined);
		await rpc('layout_switch', { layoutId: 'main' });

		await waitForState({ isLive: false, isLocked: false, status: 'open' });
	});

	it('asks before its module is turned off while it is live, and then goes off air', async () => {
		const setEnabled = (enabled: boolean) =>
			rpc('module_set_enabled', { moduleId: 'streamline.microphone', enabled });
		const turnOffAndPress = async (label: string) => {
			const answered = setEnabled(false);
			await waitUntil('the question', () => windowShowsDialog(app.ui));
			const question = await textOf('[role="dialog"] p');
			assert.ok(question.includes(`Microphone: ${DESK}`), question);
			await run(
				`[...document.querySelectorAll('[role="dialog"] button')]
					.find((button) => button.textContent.trim() === arguments[0])
					.click();
				return null;`,
				label
			);
			return answered;
		};
		await lock();

		assert.equal(await turnOffAndPress('Cancel'), false);
		assert.equal((await microphone())?.isLive, true);

		assert.equal(await turnOffAndPress('Turn off'), true);
		await waitUntil('no microphone', async () => (await microphone()) === undefined);

		await setEnabled(true);
		await waitForState({ isLive: false, isLocked: false, status: 'open' });
	});

	it('goes off air when its windows are hidden, and is off air when they show again', async () => {
		const setHidden = (hidden: boolean) =>
			rpc('module_set_hidden', { moduleId: 'streamline.microphone', hidden });
		await lock();

		await setHidden(true);
		await waitForState({ isLive: false, isLocked: false, status: 'open' });

		await setHidden(false);
		await waitForStatus('Off air.');
	});

	it('goes off air when its device goes, and is off air when that is back', async () => {
		const before = await places();
		await lock();

		await soundServer.remove(DESK);
		await waitForState({ isLive: false, status: 'missing' });
		await waitForStatus('Microphone missing.');
		await assertNothingMoved(before);

		await soundServer.addMicrophone(DESK);
		await waitUntil(
			'the microphone',
			async () => (await microphone())?.status === 'open',
			SHELL_TIMEOUT_MS
		);
		assert.equal((await microphone())?.isLive, false);
		await assertNothingMoved(before);
	});

	it('records with the microphone that the user picks', async () => {
		await soundServer.addMicrophone(HEADSET);
		const list = `${WINDOW} select`;
		await waitUntil('the list to show both', async () => (await textOf(list)).includes(HEADSET));

		await run(
			`const list = document.querySelector(arguments[0]);
			list.value = arguments[1];
			list.dispatchEvent(new Event('change', { bubbles: true }));
			return null;`,
			list,
			`pipewire:${HEADSET}`
		);

		await waitForState({
			status: 'open',
			inputDevice: { id: `pipewire:${HEADSET}`, name: HEADSET }
		});
		await waitUntil('the title of the window', async () =>
			(await textOf(`${WINDOW} [data-title-text]`)).includes(HEADSET)
		);
		await soundServer.remove(HEADSET);
	});

	it('says that another window has its microphone', async () => {
		const settings = { deviceId: `pipewire:${DESK}` };
		const second = instance('microphone-b', 'streamline.microphone', { x: 400 }, settings);
		await showLayout({}, settings, [second]);
		await waitForStatus('Off air.');

		await waitUntil('the second window to say so', async () =>
			(await textOf('[data-window-id="microphone-b"] [role="status"]')).includes(
				"Doesn't open. Another window may use it."
			)
		);
		assert.equal(
			await textOf('[data-window-id="microphone-b"] [data-title-text]'),
			`Microphone: ${DESK}`
		);
	});

	it('has room for every text of the line under the list, and moves nothing for any', async () => {
		const texts = await statusTexts();
		assert.notEqual(texts.length, 0);
		const tooLong = texts.join(' ');
		const before = await places();
		const cutOff: string[] = [];

		for (const text of ['', ...texts, tooLong]) {
			const isWhole = await run<boolean>(
				`const line = document.querySelector(arguments[0]);
				line.textContent = arguments[1];
				return line.scrollHeight <= line.clientHeight && line.scrollWidth <= line.clientWidth;`,
				STATUS,
				text
			);
			if (!isWhole) cutOff.push(text);
			await assertNothingMoved(before);
		}
		assert.deepEqual(cutOff, [tooLong]);
	});

	for (const [size, place] of [
		['smallest', { width: 200, height: 150 }],
		['lowest', { width: 420, height: 150 }],
		['narrowest', { width: 200, height: 420 }]
	] as const) {
		it(`shows all its controls at the ${size} size, and moves nothing there`, async () => {
			await showLayout(place, { deviceId: `pipewire:${DESK}` });
			await waitForStatus('Off air.');
			const before = await places();
			const controls = await run<{ name: string; fits: boolean }[]>(
				`const root = document.querySelector(arguments[0]);
				const window = root.getBoundingClientRect();
				return [...root.querySelectorAll('[data-microphone] :is(button, select, input)')].map((control) => {
					const { left, top, right, bottom, width, height } = control.getBoundingClientRect();
					const fits =
						Math.min(width, height) >= 12 &&
						left >= window.left && top >= window.top &&
						right <= window.right && bottom <= window.bottom;
					return { name: control.ariaLabel ?? control.title, fits };
				});`,
				WINDOW
			);
			assert.equal(controls.length, 6);
			assert.deepEqual(
				controls.filter(({ fits }) => !fits),
				[]
			);

			await holdTheButton();
			await assertNothingMoved(before);
			await app.ui.release();
			await waitForState({ isLive: false });
			await lock();
			await assertNothingMoved(before);
		});
	}

	it('has the state that plugins get the types of', () => {
		assert.deepEqual(problemsOf(sent), []);
		assert.deepEqual(fieldsWithoutValue(sent), []);
	});

	// The last one, as the tone stops when this output closes.
	it('says why the user does not hear himself, and no longer once he can', async () => {
		const settings = { deviceId: `pipewire:${DESK}`, selfMonitor: true };
		await showLayout({}, settings);
		await waitForStatus("No Local Output, so you don't hear yourself.");

		const localOutput = instance('output-a', 'streamline.local-output', { x: 400, zIndex: 2 });
		await showLayout({}, settings, [localOutput]);

		await waitUntil('the output', async () =>
			(await textOf('[data-window-id="output-a"] [data-title-text]')).includes(OUTPUT_NAME)
		);
		await waitForStatus('Off air.');
	});
});
