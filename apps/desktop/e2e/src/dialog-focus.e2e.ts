import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** More presses than there are controls in any dialog, so Tab goes round. */
const ROUND_PRESSES = 48;

const instance = (
	id: string,
	moduleId: string,
	place: { x: number; y: number; width: number; height: number },
	zIndex: number
) => ({ id, moduleId, title: id, ...place, zIndex, minimized: false, settingsJson: '{}' });

/** The library lies over a part of the encoders window, where its dialogs are. */
const WINDOWS = [
	instance('encoders', 'streamline.encoders', { x: 20, y: 20, width: 560, height: 420 }, 1),
	instance('library', 'streamline.library', { x: 420, y: 140, width: 480, height: 420 }, 2)
];

interface Focus {
	/** The text or the label of what has the focus. */
	name: string;
	/** The window that has the focus, or that the dialog with the focus belongs to. */
	window: string | null;
	inDialog: boolean;
	/** Whether the middle of the top dialog shows the dialog, and not something over it. */
	dialogOnTop: boolean;
}

const FOCUS = `
	const active = document.activeElement;
	const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1);
	let dialogOnTop = false;
	if (dialog) {
		const { left, top, width, height } = dialog.getBoundingClientRect();
		dialogOnTop = [0.1, 0.5, 0.9].every((across) =>
			[0.1, 0.5, 0.9].every((down) =>
				dialog.contains(document.elementFromPoint(left + width * across, top + height * down))
			)
		);
	}
	const owner = active.closest('[data-window-id], [data-dialog-of]')?.dataset;
	const field = active.closest('label')?.firstElementChild?.firstElementChild;
	return {
		name: active === document.body ? 'body' : (field?.textContent || active.title || active.textContent).trim(),
		window: owner?.windowId ?? owner?.dialogOf ?? null,
		inDialog: Boolean(dialog?.contains(active)),
		dialogOnTop
	};
`;

describe('the focus of a dialog of a module window, in the real app', () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const focus = () => run<Focus>(FOCUS);

	const BUTTON = `[...document.querySelectorAll('button')].find(
		(candidate) => (candidate.title || candidate.textContent.trim()) === arguments[0]
	)`;
	const focusButton = (label: string) => run(`${BUTTON}.focus(); return null;`, label);
	const clickByCode = (label: string) => run(`${BUTTON}.click(); return null;`, label);
	const FIELD = `[...document.querySelectorAll('[role="dialog"] label')].find(
		(label) => label.firstElementChild.firstElementChild?.textContent.trim() === arguments[0]
	)`;
	const focusField = (label: string) =>
		run(`${FIELD}.querySelector('input, select').focus(); return null;`, label);
	/** What a field with a list holds, and how many options its open list shows. */
	const comboOf = (label: string) =>
		run<{ value: string; options: number }>(
			`const field = ${FIELD};
			return {
				value: field.querySelector('input').value,
				options: field.querySelectorAll('button:not([aria-label])').length
			};`,
			label
		);
	const hasDialog = () =>
		run<boolean>(`return document.querySelector('[role="dialog"]') !== null;`);

	const openWithEnter = async (label: string) => {
		await focusButton(label);
		await app.ui.press(KEYS.enter);
		await waitUntil('the dialog', hasDialog);
	};

	const closeWithEscape = async () => {
		await app.ui.press(KEYS.escape);
		await waitUntil('the dialog to close', async () => !(await hasDialog()));
	};

	/** Presses Tab or Shift+Tab for a few rounds, and gives where the focus went. */
	const goRound = async (...keys: string[]) => {
		const seen: string[] = [];
		for (let presses = 0; presses < ROUND_PRESSES; presses++) {
			await app.ui.press(...keys);
			const { name, window, inDialog, dialogOnTop } = await focus();
			assert.deepEqual(
				{ window, inDialog, dialogOnTop },
				{ window: 'encoders', inDialog: true, dialogOnTop: true },
				`after ${presses + 1} presses, on ${name}`
			);
			seen.push(name);
		}
		return new Set(seen);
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
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances: WINDOWS
					}
				}
			});
			await app.ui.reload();
			await waitUntil(
				'the windows',
				() => run<boolean>(`return ${BUTTON} !== undefined;`, 'Add encoder'),
				SHELL_TIMEOUT_MS
			);
			await ignoreFocusLossOfTheSystem(app);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
	});

	it('starts in Name, on top of the window that lay over it, when a new encoder is added', async () => {
		await openWithEnter('Add encoder');

		assert.deepEqual(await focus(), {
			name: 'Name',
			window: 'encoders',
			inDialog: true,
			dialogOnTop: true
		});
	});

	it('goes round in the dialog with Tab', async () => {
		const seen = await goRound(KEYS.tab);

		for (const name of ['Name', 'Close', 'Save', 'Cancel']) assert.ok(seen.has(name), name);
	});

	it('goes round in the dialog with Shift+Tab', async () => {
		const seen = await goRound(KEYS.shift, KEYS.tab);

		for (const name of ['Name', 'Close', 'Save', 'Cancel']) assert.ok(seen.has(name), name);
	});

	it('goes on in another window with Tab, and Escape there leaves the dialog open', async () => {
		await run(`document.querySelector('[data-window-id="library"] button').focus(); return null;`);
		const { name: first } = await focus();

		await app.ui.press(KEYS.tab);

		const { name, window, inDialog, dialogOnTop } = await focus();
		assert.notEqual(name, first);
		assert.deepEqual(
			{ window, inDialog, dialogOnTop },
			{ window: 'library', inDialog: false, dialogOnTop: true }
		);
		await app.ui.press(KEYS.escape);
		assert.equal(await hasDialog(), true);
		await focusField('Name');
	});

	it('closes with Escape and goes back to the button that opened the dialog', async () => {
		await closeWithEscape();

		assert.equal((await focus()).name, 'Add encoder');
	});

	it('is on top when code opens the dialog while another window is in front', async () => {
		await run(`document.querySelector('[data-window-id="library"] button').focus(); return null;`);

		await clickByCode('Add encoder');
		await waitUntil('the dialog', hasDialog);

		assert.deepEqual(await focus(), {
			name: 'Name',
			window: 'encoders',
			inDialog: true,
			dialogOnTop: true
		});
	});

	it('keeps the focus on a field when an option of its list is picked with the mouse', async () => {
		await focusField('Bitrate');
		const option = await run<{ x: number; y: number }>(
			`const option = [...${FIELD}.querySelectorAll('button:not([aria-label])')].find(
				(candidate) => candidate.textContent.trim().startsWith('192')
			);
			option.scrollIntoView({ block: 'nearest' });
			const { x, y, width, height } = option.getBoundingClientRect();
			return { x: x + width / 2, y: y + height / 2 };`,
			'Bitrate'
		);

		await app.ui.clickAt(option);

		assert.equal((await focus()).name, 'Bitrate');
		assert.deepEqual(await comboOf('Bitrate'), { value: '192', options: 0 });
		await app.ui.press(KEYS.tab);
		assert.equal((await focus()).name, 'Sample rate');
	});

	it('keeps the focus on a field when an option of its list is picked with the keyboard', async () => {
		// The list of Sample rate opened when the field got the focus, and the arrow keys go into it.
		await app.ui.press(KEYS.down);
		await app.ui.press(KEYS.enter);

		assert.equal((await focus()).name, 'Sample rate');
		assert.deepEqual(await comboOf('Sample rate'), { value: '22.05', options: 0 });
		await app.ui.press(KEYS.tab);
		assert.equal((await focus()).name, 'Channels');
	});

	it('goes to the next and the previous field with Tab at once, and closes the list it leaves', async () => {
		await focusField('Bitrate');
		assert.ok((await comboOf('Bitrate')).options > 0);

		await app.ui.press(KEYS.tab);

		assert.equal((await focus()).name, 'Sample rate');
		assert.equal((await comboOf('Bitrate')).options, 0);

		await app.ui.press(KEYS.shift, KEYS.tab);

		assert.equal((await focus()).name, 'Bitrate');
		assert.equal((await comboOf('Sample rate')).options, 0);
		await app.ui.press(KEYS.shift, KEYS.tab);
		assert.equal((await focus()).name, 'Password');
		assert.equal((await comboOf('Bitrate')).options, 0);
	});

	it('chooses the option that the arrow keys highlighted when Tab leaves the list', async () => {
		await focusField('Bitrate');

		await app.ui.press(KEYS.down);
		await app.ui.press(KEYS.down);
		await app.ui.press(KEYS.tab);

		assert.equal((await focus()).name, 'Sample rate');
		assert.deepEqual(await comboOf('Bitrate'), { value: '96', options: 0 });
	});

	it('keeps what was typed when Tab leaves the list and no option is highlighted', async () => {
		await focusField('Bitrate');
		await run(`document.activeElement.select(); return null;`);
		await app.ui.typeInFocused('100');

		await app.ui.press(KEYS.tab);

		assert.equal((await focus()).name, 'Sample rate');
		assert.deepEqual(await comboOf('Bitrate'), { value: '100', options: 0 });
	});

	it('goes to the first field with an error when the host refuses a save, with every error shown', async () => {
		await app.ui.type('[role="dialog"] input[type="password"]', 'hackme');
		await focusField('Port');
		await run(`document.activeElement.select(); return null;`);
		await app.ui.typeInFocused('99999');
		await focusButton('Save');

		await app.ui.press(KEYS.enter);
		await waitUntil('the focus on the name', async () => (await focus()).name === 'Name');

		const { inDialog, dialogOnTop } = await focus();
		assert.deepEqual({ inDialog, dialogOnTop }, { inDialog: true, dialogOnTop: true });
		const shown = await run<string>(
			`return document.querySelector('[role="dialog"]').textContent;`
		);
		for (const error of ['Give the encoder a name.', 'Enter a port from 1 to 65535.']) {
			assert.ok(shown.includes(error), error);
		}
		await closeWithEscape();
		assert.equal(
			await run<number>(`return document.querySelectorAll('li[data-encoder-id]').length;`),
			0
		);
	});

	it('starts on Cancel when it asks whether to delete an encoder, and goes back to Delete', async () => {
		await app.inspect.call('rpc', {
			command: 'encoder_save',
			args: {
				encoder: {
					name: 'Main',
					encoderId: 'main',
					bitrateKbps: 128,
					sampleRate: 44100,
					channels: 2,
					host: '127.0.0.1',
					port: 1,
					tls: false,
					mount: '/e2e',
					username: null,
					passwordRef: 'encoder:main',
					publicListing: false,
					streamName: null,
					description: null,
					genre: null,
					url: null
				}
			}
		});
		await app.ui.reload();
		await waitUntil(
			'the encoder',
			() => run<boolean>(`return ${BUTTON} !== undefined;`, 'Delete'),
			SHELL_TIMEOUT_MS
		);
		await ignoreFocusLossOfTheSystem(app);

		await openWithEnter('Delete');

		assert.deepEqual(await focus(), {
			name: 'Cancel',
			window: 'encoders',
			inDialog: true,
			dialogOnTop: true
		});
		const seen = await goRound(KEYS.tab);
		assert.deepEqual([...seen].sort(), ['Cancel', 'Close', 'Delete']);
		await closeWithEscape();
		assert.equal((await focus()).name, 'Delete');
	});

	// Without a keychain, which the app is started without, saving a password asks a question.
	it('starts on Cancel when a second dialog asks where the password goes, and ends on the button', async () => {
		await openWithEnter('Add encoder');
		await app.ui.typeInFocused('Second');
		await app.ui.type('[role="dialog"] input[type="password"]', 'hackme');
		await focusField('Host');
		await app.ui.typeInFocused('127.0.0.1');

		await focusButton('Save');
		await app.ui.press(KEYS.enter);
		await waitUntil('the question', () =>
			run<boolean>(`return document.querySelectorAll('[role="dialog"]').length === 2;`)
		);

		const { name, inDialog, dialogOnTop } = await focus();
		assert.deepEqual(
			{ name, inDialog, dialogOnTop },
			{ name: 'Cancel', inDialog: true, dialogOnTop: true }
		);
		await closeWithEscape();
		await waitUntil(
			'the focus on the button that opened the first dialog',
			async () => (await focus()).name === 'Add encoder'
		);
	});
});
