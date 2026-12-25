import assert from 'node:assert/strict';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { after, before, beforeEach, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { readLogs } from './stream.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const LINUX_ONLY = { skip: process.platform !== 'linux' };
const PRIVATE_PART = 'private-part';
const REFUSED_PAGE = "refused to leave the app's own pages";
const REFUSED_WINDOW = 'refused to open a new window';

const instance = (id: string, moduleId: string, x: number, width: number) => ({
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

const DECK = '[data-window-id="deck"]';
const LIBRARY = '[data-window-id="library"]';
const SEARCH = `${LIBRARY} input[type="search"]`;
const ENCODERS = '[data-window-id="streamline.encoders"]';
const DIALOG = '[role="dialog"]';
/** Places that take no text. */
const PLACES = [DECK, LIBRARY, ENCODERS, '[role="menubar"]', 'main > div'];
/** Text fields, in a window of the app and in one of its dialogs. */
const DIALOG_FIELD = `${DIALOG} input`;

describe('what would take the real app away from its own page', () => {
	let app: RunningApp;
	let server: Server;
	let elsewhere: string;
	let requests: string[];

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);

	/**
	 * Which steps of a drag over the place, and a drop on it, the page refuses. WebDriver can't drag
	 * from another program, so the page gets the events that such a drag gives.
	 */
	const refusedSteps = (place: string, data: Record<string, string>) =>
		run<string[]>(
			`const target = document.querySelector(arguments[0]);
			return ['dragenter', 'dragover', 'drop'].filter((type) => {
				const dataTransfer = new DataTransfer();
				for (const [format, text] of Object.entries(arguments[1])) dataTransfer.setData(format, text);
				const event = new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer });
				target.dispatchEvent(event);
				return event.defaultPrevented;
			});`,
			place,
			data
		);

	const refusals = async () =>
		(await readLogs(app.dataDir))
			.split('\n')
			.filter((line) => line.includes(REFUSED_PAGE) || line.includes(REFUSED_WINDOW));

	/** Runs the script at a real click, as a webview opens windows only for a user. */
	const runAtClick = async (script: string) => {
		await run(
			`const button = document.createElement('button');
			button.id = 'leave';
			button.style.cssText = 'position: fixed; inset: 0 auto auto 0; z-index: 99999; width: 80px; height: 40px';
			button.onclick = () => {
				button.remove();
				const address = ${JSON.stringify(elsewhere)};
				${script}
			};
			document.body.append(button);`
		);
		await app.ui.click('#leave');
	};

	const assertStillHere = async () => {
		assert.equal(await run<boolean>('return window.isFirstPage === true;'), true);
		assert.deepEqual(requests, []);
	};

	before(async () => {
		server = createServer((request, response) => {
			requests.push(request.url ?? '');
			response.end('another page');
		});
		await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
		const { port } = server.address() as AddressInfo;
		elsewhere = `http://127.0.0.1:${port}/${PRIVATE_PART}`;

		app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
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
						instance('deck', 'streamline.deck', 20, 300),
						instance('library', 'streamline.library', 340, 400),
						instance('streamline.encoders', 'streamline.encoders', 760, 300)
					]
				}
			}
		});
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await waitUntil(
			'the windows',
			() =>
				run<boolean>(
					'return arguments[0].every((place) => document.querySelector(place));',
					PLACES
				),
			SHELL_TIMEOUT_MS
		);
		await run('window.isFirstPage = true;');
	});

	beforeEach(() => {
		requests = [];
	});

	after(async () => {
		await app.stop();
		server.close();
	});

	/** What another program drags, by what it is. */
	const dragsOfOtherPrograms = () => ({
		link: {
			'text/plain': elsewhere,
			'text/html': `<a href="${elsewhere}">a link</a>`,
			'text/uri-list': elsewhere
		},
		image: { 'text/plain': elsewhere, 'text/html': `<img src="${elsewhere}">` },
		text: { 'text/plain': 'some text' }
	});

	const assertDropsOn = async (place: string, refused: string[]) => {
		for (const [what, data] of Object.entries(dragsOfOtherPrograms())) {
			assert.deepEqual(await refusedSteps(place, data), refused, `${what} on ${place}`);
		}
	};
	const assertRefusesDropsOn = (place: string) =>
		assertDropsOn(place, ['dragenter', 'dragover', 'drop']);
	const assertLeavesDropsTo = (place: string) => assertDropsOn(place, []);

	it('refuses a link, an image and text of another program outside text fields', async () => {
		for (const place of PLACES) await assertRefusesDropsOn(place);

		await assertStillHere();
	});

	it('leaves them to a text field, which takes them as text', async () => {
		await assertLeavesDropsTo(SEARCH);

		await assertStillHere();
	});

	it('refuses them on an open dialog, but not in its text fields', async () => {
		await run(
			`[...document.querySelectorAll(arguments[0] + ' button')]
				.find((button) => /add/i.test(button.title || button.textContent)).click();`,
			ENCODERS
		);
		await waitUntil('the dialog', () =>
			run<boolean>('return document.querySelector(arguments[0]) !== null;', DIALOG)
		);

		await assertRefusesDropsOn(DIALOG);
		await assertLeavesDropsTo(DIALOG_FIELD);

		await assertStillHere();
	});

	it(
		'leaves the files of a file manager to the host, also in a text field',
		LINUX_ONLY,
		async () => {
			const files = { 'text/uri-list': 'file:///music/song.mp3', 'text/html': '' };

			for (const place of [DECK, SEARCH]) assert.deepEqual(await refusedSteps(place, files), []);
		}
	);

	for (const [what, script, refusal] of [
		['a script that sets the address', 'location.href = address;', REFUSED_PAGE],
		['a script that replaces the page', 'location.replace(address);', REFUSED_PAGE],
		[
			'a link',
			"const link = document.createElement('a'); link.href = address; document.body.append(link); link.click(); link.remove();",
			REFUSED_PAGE
		],
		[
			'a link to a new window',
			"const link = document.createElement('a'); link.href = address; link.target = '_blank'; document.body.append(link); link.click(); link.remove();",
			REFUSED_WINDOW
		],
		['a script that opens a window', 'window.open(address);', REFUSED_WINDOW]
	] as const) {
		it(`stays on its page for ${what}, and logs no more than the host`, async () => {
			const before = (await refusals()).length;

			await runAtClick(script);

			const lines = await waitUntil('the refusal in the log', async () => {
				const all = await refusals();
				return all.length > before && all.slice(before);
			});
			assert.equal(lines.length, 1);
			assert.match(lines[0] ?? '', new RegExp(refusal));
			assert.match(lines[0] ?? '', /127\.0\.0\.1/);
			assert.doesNotMatch(await readLogs(app.dataDir), new RegExp(PRIVATE_PART));
			await assertStillHere();
		});
	}

	it('stays on its page for a form', async () => {
		await runAtClick(
			"const form = document.createElement('form'); form.action = address; document.body.append(form); form.requestSubmit(); form.remove();"
		);
		// The page's own policy stops a form before the host hears of it. This refusal comes after it.
		const before = (await refusals()).length;
		await runAtClick('location.href = address;');
		await waitUntil('the next refusal', async () => (await refusals()).length > before);

		await assertStillHere();
	});
});
