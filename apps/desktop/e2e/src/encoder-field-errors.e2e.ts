import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { waitUntil } from './wait.ts';

const DIALOG = `document.querySelector('[role="dialog"]')`;

/** The input or select under the label that reads `arguments[0]`. */
const CONTROL = `[...document.querySelectorAll('label')]
	.find((label) => label.firstElementChild?.firstElementChild?.textContent.trim() === arguments[0])
	.querySelector('input, select')`;

/** What is wrong with every error that shows: cut off, outside the dialog, or over something else. */
const UNREADABLE = `
	const dialog = ${DIALOG};
	const textOf = (node) => {
		const range = document.createRange();
		range.selectNodeContents(node);
		return range.getBoundingClientRect();
	};
	const others = [...dialog.querySelectorAll('input, select, button')].map((control) => [
		control.tagName + ' ' + control.value,
		control.getBoundingClientRect(),
		control
	]);
	const walker = document.createTreeWalker(dialog, NodeFilter.SHOW_TEXT);
	while (walker.nextNode()) {
		const node = walker.currentNode;
		if (node.textContent.trim() !== '') others.push([node.textContent.trim(), textOf(node), node]);
	}
	const found = [];
	const edges = dialog.getBoundingClientRect();
	for (const slot of dialog.querySelectorAll('[data-slot="error"]')) {
		const error = slot.textContent.trim();
		if (error === '') continue;
		const text = textOf(slot);
		if (getComputedStyle(slot).overflowX === 'hidden' && slot.scrollWidth > slot.clientWidth) {
			found.push(error + ': shows ' + slot.clientWidth + ' of ' + slot.scrollWidth + ' px');
		}
		if (text.left < edges.left || text.right > edges.right) found.push(error + ': leaves the dialog');
		for (const [name, rect, node] of others) {
			if (slot.contains(node)) continue;
			const across = Math.min(text.right, rect.right) - Math.max(text.left, rect.left);
			const down = Math.min(text.bottom, rect.bottom) - Math.max(text.top, rect.top);
			if (across > 0.5 && down > 0.5) found.push(error + ': lies over ' + name);
		}
	}
	return found;`;

/** Where every field and label sits, measured from the first one so that scrolling is no move. */
const PLACES = `
	const found = [...${DIALOG}.querySelectorAll('input, select, .form-field-label, .form-section-label')];
	const first = found[0].getBoundingClientRect();
	return found.map((element) => {
		const { x, y, width, height } = element.getBoundingClientRect();
		return [x - first.x, y - first.y, width, height].map(Math.round).join(' ');
	});`;

/** How much wider than its room the placeholder of the field under the label `arguments[0]` is. */
const PLACEHOLDER_CUT_OFF = `
	const input = ${CONTROL};
	const style = getComputedStyle(input);
	const canvasCtx = document.createElement('canvas').getContext('2d');
	canvasCtx.font = style.font;
	const room = input.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
	return Math.max(0, canvasCtx.measureText(input.placeholder).width - room);`;

/** Where the buttons of the dialog sit, but the one of the stored password, measured like `PLACES`. */
const BUTTONS = `
	const found = [...${DIALOG}.querySelectorAll('button')].filter(
		(button) => !button.closest('[data-slot="stored-password"]')
	);
	const first = ${DIALOG}.getBoundingClientRect();
	return found.map((button) => {
		const { x, y, width, height } = button.getBoundingClientRect();
		return [x - first.x, y - first.y, width, height].map(Math.round).join(' ');
	});`;

/** The button of the stored password: null when it is not there, else its text, how much of it is cut off, and whether it is in the dialog. */
const STORED_PASSWORD_BUTTON = `
	const button = ${DIALOG}.querySelector('[data-slot="stored-password"] button');
	if (!button) return null;
	const rect = button.getBoundingClientRect();
	const edges = ${DIALOG}.getBoundingClientRect();
	return {
		text: button.textContent.trim(),
		cutOff: Math.max(0, button.scrollWidth - button.clientWidth),
		insideDialog: rect.left >= edges.left && rect.right <= edges.right
	};`;

const SHOWN = `return [...${DIALOG}.querySelectorAll('[data-slot="error"]')]
	.map((slot) => slot.textContent.trim())
	.filter((text) => text !== '');`;

for (const [language, locale] of [
	['en', 'en_US.UTF-8'],
	['nl', 'nl_NL.UTF-8']
] as const) {
	const messages = JSON.parse(
		readFileSync(
			new URL(`../../../../modules/encoders/messages/${language}.json`, import.meta.url),
			'utf8'
		)
	) as Record<string, string>;
	const text = (key: string) => messages[`encoders_${key}`] ?? '';

	describe(`the errors in the encoder dialog, ${language}`, () => {
		let app: RunningApp;
		let places: string[];

		before(
			async () => {
				app = await startApp({
					environment: {
						STREAMLINE_AUDIO_BACKEND: 'null',
						LANGUAGE: language,
						LANG: locale,
						LC_ALL: locale,
						// No session bus: the run can't reach the keychain of the user who runs it.
						DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent'
					}
				});
				await waitUntil(
					'the menu bar',
					() =>
						app.ui.executeScript<boolean>(
							`return document.querySelector('[role="menubar"]') !== null;`
						),
					30000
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
							instances: [
								{
									id: 'encoders',
									moduleId: 'streamline.encoders',
									title: 'Encoders',
									x: 20,
									y: 20,
									width: 560,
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
				const add = `document.querySelector('[data-window-id] button[title=' + JSON.stringify(arguments[0]) + ']')`;
				await waitUntil(
					'the add button',
					() => app.ui.executeScript<boolean>(`return ${add} !== null;`, text('add')),
					30000
				);
				await app.ui.executeScript(`${add}.click(); return null;`, text('add'));
				await waitUntil('the dialog', () =>
					app.ui.executeScript<boolean>(`return ${DIALOG} !== null;`)
				);
				await dialogsArePlaced(app.ui);
				places = await app.ui.executeScript<string[]>(PLACES);
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
		});

		const fill = (field: string, value: string) =>
			app.ui.executeScript(
				`const control = ${CONTROL};
				control.value = arguments[1];
				control.dispatchEvent(new Event('input', { bubbles: true }));
				return null;`,
				text(`field_${field}`),
				value
			);

		const saveShows = (...errors: string[]) => pressAndShow('save', ...errors);

		async function pressAndShow(button: string, ...errors: string[]) {
			await app.ui.executeScript(
				`[...${DIALOG}.querySelectorAll('button')].find((button) => button.textContent.trim() === arguments[0]).click(); return null;`,
				text(button)
			);
			const expected = errors.toSorted().join('\n');
			let shown: string[] = [];
			await waitUntil(`the errors ${expected}`, async () => {
				shown = await app.ui.executeScript<string[]>(SHOWN);
				return shown.toSorted().join('\n') === expected;
			});
		}

		async function allReadableAndNothingMoved() {
			assert.deepEqual(await app.ui.executeScript(UNREADABLE), []);
			assert.deepEqual(await app.ui.executeScript(PLACES), places);
		}

		it('shows the errors of an empty form at once, with no password in it', async () => {
			assert.equal(
				await app.ui.executeScript<string>(
					`return ${CONTROL}.placeholder;`,
					text('field_password')
				),
				text('field_password_asked_at_start')
			);
			assert.equal(await app.ui.executeScript(PLACEHOLDER_CUT_OFF, text('field_password')), 0);

			await saveShows(text('error_missing_name'), text('error_invalid_host'));

			await allReadableAndNothingMoved();
		});

		it('shows the errors of many fields at once in full', async () => {
			await fill('password', 'hackme');
			await fill('host', 'radio.example.com/live');
			await fill('port', '99999');
			await fill('bitrate', '100');
			await fill('stream_name', 'a\tb');
			await fill('genre', 'a\tb');
			await fill('mount', 'live');
			await saveShows(
				text('error_missing_name'),
				text('error_invalid_host'),
				text('error_invalid_port'),
				text('error_invalid_mount'),
				text('error_unsupported_bitrate').replace('{kbps}', '100'),
				text('error_control_character'),
				text('error_control_character')
			);
			await allReadableAndNothingMoved();
		});

		it('shows the sample rate error in full', async () => {
			await fill('name', 'e2e');
			await fill('host', '127.0.0.1');
			await fill('port', '8000');
			await fill('mount', '/live');
			await fill('stream_name', '');
			await fill('genre', '');
			await fill('sample_rate', '12');
			await saveShows(text('error_unsupported_sample_rate'));
			await allReadableAndNothingMoved();
		});

		it('keeps the columns as wide, however long an error is', async () => {
			await app.ui.executeScript(
				`for (const slot of ${DIALOG}.querySelectorAll('[data-slot="error"]')) slot.textContent = 'w'.repeat(200);
				return null;`
			);
			assert.deepEqual(await app.ui.executeScript(PLACES), places);
		});

		describe('of an encoder that is saved', () => {
			const encoder = {
				name: 'Main',
				encoderId: 'main',
				bitrateKbps: 128,
				sampleRate: 48_000,
				channels: 2,
				host: '127.0.0.1',
				port: 1,
				tls: false,
				mount: '/e2e',
				username: null,
				publicListing: false,
				streamName: null,
				description: null,
				genre: null,
				url: null
			};

			const save = (changes: Partial<typeof encoder> = {}) =>
				app.inspect.call('rpc', {
					command: 'encoder_save',
					args: { encoder: { ...encoder, ...changes } }
				});

			const openWith = async (label: string) => {
				const button = `document.querySelector('li[data-encoder-id] button[title=' + JSON.stringify(arguments[0]) + ']')`;
				await waitUntil(
					`the button ${label}`,
					() => app.ui.executeScript<boolean>(`return ${button} !== null;`, label),
					30000
				);
				await app.ui.executeScript(`${button}.click(); return null;`, label);
				await waitUntil('the dialog', () =>
					app.ui.executeScript<boolean>(`return ${DIALOG} !== null;`)
				);
				await dialogsArePlaced(app.ui);
				places = await app.ui.executeScript<string[]>(PLACES);
			};

			const placeholder = () =>
				app.ui.executeScript<string>(`return ${CONTROL}.placeholder;`, text('field_password'));

			beforeEach(async () => {
				await save();
				await app.inspect.call('rpc', { command: 'secret_delete', args: { encoderId: 'main' } });
				await app.ui.reload();
			});

			it('shows in full that another server asks for the password at the start, and offers the stored one', async () => {
				await app.inspect.call('rpc', {
					command: 'secret_keep_in_memory',
					args: {
						encoderId: 'main',
						server: { host: '127.0.0.1', port: 1, tls: false },
						password: 'hackme'
					}
				});
				await openWith(text('edit'));
				await waitUntil(
					'the host to say where the password is stored for',
					async () => (await placeholder()) === text('field_password_unchanged')
				);
				assert.equal(await app.ui.executeScript(PLACEHOLDER_CUT_OFF, text('field_password')), 0);
				const buttons = await app.ui.executeScript<string[]>(BUTTONS);
				assert.equal(await app.ui.executeScript(STORED_PASSWORD_BUTTON), null);

				await fill('host', 'other.example');

				assert.equal(await placeholder(), text('field_password_asked_at_start'));
				assert.equal(await app.ui.executeScript(PLACEHOLDER_CUT_OFF, text('field_password')), 0);
				assert.deepEqual(await app.ui.executeScript(STORED_PASSWORD_BUTTON), {
					text: text('use_stored_password'),
					cutOff: 0,
					insideDialog: true
				});
				assert.deepEqual(await app.ui.executeScript(PLACES), places);
				assert.deepEqual(await app.ui.executeScript(BUTTONS), buttons);
				assert.deepEqual(await app.ui.executeScript(UNREADABLE), []);
			});

			it('has room for the line that says the stored password will be used', async () => {
				await openWith(text('edit'));
				await fill('host', 'other.example');
				const slotHeight = () =>
					app.ui.executeScript<number>(
						`return ${DIALOG}.querySelector('[data-slot="stored-password"]').getBoundingClientRect().height;`
					);
				const heightWithButton = await slotHeight();

				// The yes is a message of the system, which no test shows: put the line where it goes.
				const line = await app.ui.executeScript<{ cutOff: number; insideDialog: boolean }>(
					`const slot = ${DIALOG}.querySelector('[data-slot="stored-password"]');
					const line = document.createElement('p');
					line.className = 'min-w-0 truncate text-xs text-primary-200';
					line.textContent = arguments[0];
					slot.replaceChildren(line);
					const rect = line.getBoundingClientRect();
					const edges = ${DIALOG}.getBoundingClientRect();
					return {
						cutOff: line.scrollWidth - line.clientWidth,
						insideDialog: rect.left >= edges.left && rect.right <= edges.right
					};`,
					text('stored_password_will_be_used')
				);

				assert.deepEqual(line, { cutOff: 0, insideDialog: true });
				assert.equal(await slotHeight(), heightWithButton);
				assert.deepEqual(await app.ui.executeScript(PLACES), places);
				assert.deepEqual(await app.ui.executeScript(UNREADABLE), []);
			});

			it('shows in full that the server changed while it asked for the password', async () => {
				await openWith(text('start'));
				await save({ host: `${'long-name.'.repeat(5)}example` });
				await fill('password', 'hackme');

				await pressAndShow('start', text('error_server_changed'));

				await allReadableAndNothingMoved();
			});
		});
	});
}
