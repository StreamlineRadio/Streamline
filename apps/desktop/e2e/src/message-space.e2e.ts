import assert from 'node:assert/strict';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { spaceAroundText, type SpaceAroundText } from './ink.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const LIBRARY = '[data-window-id="library-a"]';
const LIST = `${LIBRARY} [data-library-list]`;
const MEASURED = '[data-measured]';
/**
 * The font decides where the letters sit in their line. With the usual fonts they are in the middle
 * or up to 2 px above it, and never below it.
 */
const MORE_BELOW_PX = 2;
const MORE_ABOVE_PX = 1;
/** The same font puts the letters of every message in the same place, so these are the same. */
const SAME_PX = 1;

const SERVER = { host: '127.0.0.1', port: 18_000, tls: false };

describe('the space above and below the text of a message', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/** Calls a command as any script in the main window can. */
	const invoke = (command: string, args: Record<string, unknown>) =>
		run<unknown>(
			`return window.__TAURI_INTERNALS__.invoke(arguments[0], arguments[1]).then(
				(answer) => answer,
				(err) => err
			);`,
			command,
			args
		);

	const middleOf = (selector: string) =>
		run<{ x: number; y: number }>(
			`const { x, y, width, height } = document.querySelector(arguments[0]).getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			selector
		);

	/** Marks the message that says `text` once it has stopped moving, so it can be measured. */
	const mark = (text: string) =>
		waitUntil(`the message "${text}" to rest`, () =>
			run<boolean>(
				`for (const old of document.querySelectorAll(arguments[1])) old.removeAttribute('data-measured');
				const toast = [...document.querySelectorAll('[role="alert"]')].find((candidate) =>
					candidate.textContent.includes(arguments[0])
				);
				const stackItem = toast?.closest('[data-toast-id]');
				if (!toast || stackItem.getAnimations().length > 0) return false;
				toast.setAttribute('data-measured', '');
				return true;`,
				text,
				MEASURED
			)
		);

	/** The space around the text of the message, and how many lines the text has. */
	const measure = async (text: string) => {
		await mark(text);
		const lines = await run<number>(
			`const toast = document.querySelector(arguments[0]);
			const message = toast.querySelector('span[id]') ?? toast.querySelector('.min-w-0 > span');
			return Math.round(message.getBoundingClientRect().height / parseFloat(getComputedStyle(message).lineHeight));`,
			MEASURED
		);
		return { space: await spaceAroundText(app, MEASURED), lines };
	};

	/**
	 * Puts a button under the text of the measured message, where `Toast` puts the one of a message
	 * with an action. The app raises no such message yet.
	 */
	const addButton = () =>
		run(
			`const button = document.createElement('button');
			button.className = 'rounded border px-2 py-0.5 text-xs font-medium';
			button.textContent = 'Undo';
			document.querySelector(arguments[0]).querySelector('.min-w-0').append(button);`,
			MEASURED
		);

	const assertLevel = (space: SpaceAroundText, what: string) =>
		assert.ok(
			space.below - space.above <= MORE_BELOW_PX && space.above - space.below <= MORE_ABOVE_PX,
			`${what}: ${space.above} px above the letters and ${space.below} px below them`
		);

	const sayMissing = async (file: string) => {
		await app.inspect.call('drop_files', { paths: [file], at: await middleOf(LIST) });
		const text = `There is nothing at ${file}.`;
		await waitUntil(`the message about ${file}`, () =>
			run<boolean>(
				`return [...document.querySelectorAll('[role="alert"]')].some((toast) => toast.textContent.includes(arguments[0]));`,
				text
			)
		);
		return text;
	};

	before(
		async () => {
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent'
				}
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await app.ui.resizeWindow(1280, 800);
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
							{
								id: 'library-a',
								moduleId: 'streamline.library',
								title: 'library',
								x: 20,
								y: 20,
								width: 380,
								height: 420,
								zIndex: 1,
								minimized: false,
								settingsJson: '{}'
							}
						]
					}
				}
			});
			await app.ui.reload();
			await ignoreFocusLossOfTheSystem(app);
			await waitUntil(
				'the library',
				() => run<boolean>(`return document.querySelector('${LIST}') !== null;`),
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('is the same in a message of a module window, whether it has one line or two', async (testContext) => {
		const oneLine = path.resolve('/', 'a.wav');
		const twoLines = path.resolve(
			'/',
			'media',
			'shows',
			'Evening_Show_Opening_Jingle_Final_Master.wav'
		);
		const shortText = await sayMissing(oneLine);
		const longText = await sayMissing(twoLines);

		const { space: one, lines: oneCount } = await measure(shortText);
		const { space: two, lines: twoCount } = await measure(longText);

		assert.deepEqual([oneCount, twoCount], [1, 2]);
		testContext.diagnostic(`one line ${JSON.stringify(one)}, two lines ${JSON.stringify(two)}`);
		assertLevel(one, 'one line');
		assertLevel(two, 'two lines');
		assert.ok(
			Math.abs(one.above - two.above) <= SAME_PX && Math.abs(one.below - two.below) <= SAME_PX,
			`one line ${JSON.stringify(one)} and two lines ${JSON.stringify(two)} differ`
		);
	});

	it('is the same in a message of the app itself, which has more lines and a bigger text, also with a button under it', async (testContext) => {
		const encoder = {
			name: 'Main',
			encoderId: 'main',
			bitrateKbps: 128,
			sampleRate: 48_000,
			channels: 2,
			...SERVER,
			mount: '/live',
			username: null,
			publicListing: false,
			streamName: null,
			description: null,
			genre: null,
			url: null
		};
		await invoke('encoder_save', { encoder });
		await invoke('secret_keep_in_memory', {
			encoderId: 'main',
			server: SERVER,
			password: 'hackme'
		});

		const text = "Streamline couldn't store the password.";
		const { space, lines } = await measure(text);
		await addButton();
		const { space: withButton } = await measure(text);

		assert.ok(lines > 1, `the message has ${lines} lines`);
		testContext.diagnostic(
			`without a button ${JSON.stringify(space)}, with one ${JSON.stringify(withButton)}`
		);
		assertLevel(space, 'the message of the app');
		assertLevel(withButton, 'the message of the app with a button');
	});
});
