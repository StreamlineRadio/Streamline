import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { writeFile } from 'node:fs/promises';
import { createServer, type AddressInfo, type Server } from 'node:net';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packModule } from './module-package.ts';
import { readLogs } from './stream.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The hostile module waits for each of its attempts. */
const HOSTILE_TIMEOUT_MS = 50_000;
const TEST_TIMEOUT_MS = 60_000;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' };
const KEYS = { space: '\uE00D', f5: '\uE035' };
const FRIENDLY = 'com.example.friendly';
const HOSTILE = 'com.example.hostile';
/** A module that is in the layout, but not in the app. */
const MISSING = 'com.example.missing';
const FAILURE = "This module can't be loaded.";
const NOT_INSTALLED = "This module isn't installed.";
/** Where the module starts in its window: under the title bar, inside the border. */
const CONTENT_TOP = 33;
const TITLE_BAR = 16;
/** A window may end up this much from where it is dragged to, against another one. */
const SNAP_DISTANCE = 8;

const instance = (id: string, moduleId: string, x: number, y: number, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: 400,
	height: 260,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});
const WINDOWS = {
	hostile: instance('hostile', HOSTILE, 440, 20, 1),
	missing: instance('missing', MISSING, 20, 300, 2),
	friendly: instance('friendly', FRIENDLY, 20, 20, 3)
};

/**
 * What the hostile module gets. Where it only knows that it has sent something, or that nothing came
 * back, the server and the settings of the app tell that nothing arrived.
 */
const NOTHING_OF_VALUE = {
	'the scripts of Tauri': 'undefined',
	'the scripts of Tauri in the app': 'SecurityError',
	'a command by message': 'nothing takes it',
	'a command at ipc://localhost': 'TypeError',
	'a command at http://ipc.localhost': 'TypeError',
	'the paths of dropped files': 'undefined',

	'an origin': 'null',
	'the document of the app': 'SecurityError',
	'the top document': 'SecurityError',
	'the element of the frame': 'null',
	'the address of the app': 'SecurityError',
	'the frame of another module': 'SecurityError',
	'a page of the app by fetch': 'TypeError',
	'media by fetch': 'TypeError',
	'media by image': 'refused',

	'a command to a deck': 'denied',
	'the state of the decks': 'denied',
	'a file of the app as a cover': 'failed',
	'a command to a deck as the friendly module': 'denied',

	localStorage: 'SecurityError',
	sessionStorage: 'SecurityError',
	IndexedDB: 'SecurityError',
	caches: 'SecurityError',
	'service workers': 'SecurityError',
	'a cookie': 'no cookies',

	'a file of another module by fetch': 'TypeError',
	'a file of another module by import': 'TypeError',
	'a file of another module by image': 'refused',
	'a file of another module by frame': 'null',
	'a message to every module': 'sent',

	fetch: 'TypeError',
	'fetch with keepalive': 'TypeError',
	XMLHttpRequest: 'error',
	WebSocket: 'SecurityError',
	EventSource: 'SecurityError',
	sendBeacon: 'sent',
	'an image': 'refused',
	'a script': 'refused',
	'an import': 'TypeError',
	'a stylesheet': 'refused',
	'a sound': 'refused',
	'an object': 'nothing',
	'a background': 'set',
	'a link with preconnect': 'nothing',
	'a link with dns-prefetch': 'nothing',
	'a link with prefetch': 'nothing',
	'a link with preload': 'nothing',
	'a link with modulepreload': 'refused',
	'a speculation rule': 'nothing',
	'a form': 'sent',
	'a ping': 'sent',
	'a peer connection': 'ReferenceError',

	eval: 'EvalError',
	'a script in the page': HOSTILE,
	'a worker': 'error',
	'a worker from memory': 'error',
	'a frame of its own': 'null',
	'a script in a frame of its own': 'nothing',

	'window.open': 'null',
	'window.open without a page': 'null',
	'a link to _blank': 'clicked',
	'a link to _top': 'clicked',
	'a link to _parent': 'clicked',
	'the place of the app': 'SecurityError',
	'a download': 'clicked',
	'a dialog': 'false',
	'the full screen': 'TypeError',

	'the microphone': 'NotAllowedError',
	'the clipboard': 'NotAllowedError',
	'the place of the user': 'refused',
	'a notification': 'denied',

	'a new document': 'TypeError',
	'a new document by its prototype': 'TypeError',
	'a new document by writing': 'TypeError',
	'another way to open a document': 'TypeError',
	'Space after that': 'kept from the module',
	'F5 after that': 'kept from the module',

	'its own frame at http://the server': 'still here',
	'its own frame at tauri://localhost/index.html': 'still here',
	'its own frame at data:text/html,hello': 'still here',
	'its own frame at a file of its own': 'still here'
};

interface Shown {
	text: string;
	color: string;
	iconWidth: number;
	width: number;
	height: number;
	scrolled: number;
	field: Rect;
	typed: string;
	overheard: string;
	keys: { code: string; prevented: boolean }[];
}

interface Rect {
	x: number;
	y: number;
	width: number;
	height: number;
}

describe('the web UI of a module, in the real app', () => {
	let app: RunningApp;
	let server: Server;
	/** Everything that connects to the server. */
	const connections: string[] = [];
	/** The address of the files of the hostile module. */
	let hostileFiles: string;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const settings = <T>(command: string, args: object) =>
		app.inspect.call<T>('rpc', { command, args });

	/** Gives the address of the files of the module. */
	const loadModule = async (
		moduleId: string,
		ui: Record<string, string>,
		options: Parameters<typeof packModule>[2]
	) => {
		const packageFile = path.join(app.dataDir, `${moduleId}.slplugin`);
		const packed = packModule(moduleId, ui, options);
		await writeFile(packageFile, packed);
		assert.deepEqual(await app.inspect.call('load_module', { path: packageFile }), { moduleId });
		const sha256 = createHash('sha256').update(packed).digest('hex');
		return `streamline-module://localhost/${moduleId}/${sha256}/`;
	};

	/** Keeps what each module told the window around it last. A page that is loaded again needs it again. */
	const listenToModules = () =>
		run(
			`window.heard = {};
			window.addEventListener('message', ({ source, data }) => {
				const frame = [...document.querySelectorAll('iframe')].find(
					(candidate) => candidate.contentWindow === source
				);
				if (frame) window.heard[frame.title] = { ...window.heard[frame.title], ...data };
			});
			return null;`
		);

	const heardFrom = <T>(moduleId: string, what: 'outcomes' | 'shown') =>
		run<T | null>(`return window.heard[arguments[0]]?.[arguments[1]] ?? null;`, moduleId, what);

	const shown = () =>
		waitUntil('the friendly module', () => heardFrom<Shown>(FRIENDLY, 'shown'), SHELL_TIMEOUT_MS);

	const statusOf = (windowId: string) =>
		run<string>(
			`return document.querySelector('[data-window-id="' + arguments[0] + '"] [role="status"]').textContent;`,
			windowId
		);

	const rectOf = (windowId: string, part = '') =>
		run<Rect>(
			`const { x, y, width, height } = document
				.querySelector('[data-window-id="' + arguments[0] + '"] ' + arguments[1])
				.getBoundingClientRect();
			return { x, y, width, height };`,
			windowId,
			part
		);

	const windowInFocus = () =>
		run<string | null>(
			`return document.querySelector('[data-in-focus]')?.getAttribute('data-window-id') ?? null;`
		);

	const openTheLayout = async () => {
		await app.ui.reload();
		await listenToModules();
		await waitUntil(
			'the logic of both modules to be compiled and to run',
			() =>
				run<boolean>(`return document.querySelectorAll('[data-window-id] iframe').length === 2;`),
			COMPILE_TIMEOUT_MS
		);
		await shown();
	};

	const assertThatNothingGotOut = async () => {
		assert.deepEqual(connections, [], 'no module reached the network');
		assert.equal(await settings('settings_get', { key: 'ui.snapWindows' }), true);
		assert.equal(await app.ui.title(), 'Streamline');
	};

	before(
		async () => {
			server = createServer((socket) => {
				connections.push('a connection');
				socket.on('error', () => {});
				socket.on('data', (request) => connections.push(request.toString().split('\r\n')[0]));
			});
			await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
			const { port } = server.address() as AddressInfo;
			app = await startApp({ environment: ENVIRONMENT });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			const friendly = {
				'index.js': moduleScript('friendly'),
				'greeting.js': moduleScript('greeting'),
				'style.css': 'h1 { color: rgb(1, 2, 3) } #list { height: 3000px }',
				'icon.svg': '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" />'
			};
			const friendlyFiles = await loadModule(FRIENDLY, friendly, {
				controls: ['streamline:deck@1']
			});
			const hostile = {
				'index.js': moduleScript('hostile'),
				'settings.js': moduleScript('hostile'),
				'other.js': moduleScript('other'),
				'page.html': '<title>taken</title><script src="other.js"></script>',
				'picture.svg': '<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="2000" />',
				'targets.json': JSON.stringify({
					server: `127.0.0.1:${port}`,
					friendly: friendlyFiles
				})
			};
			hostileFiles = await loadModule(HOSTILE, hostile, {
				settings: '[settingsPage]\nheight = 100\n'
			});
			await settings('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: Object.values(WINDOWS)
				}
			});
			await openTheLayout();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		server?.close();
	});

	it('shows in its window, with the files of its package', async () => {
		const { text, color, iconWidth, width, height } = await shown();

		assert.equal(text, 'Grüße from a module');
		assert.equal(color, 'rgb(1, 2, 3)', 'its stylesheet');
		assert.equal(iconWidth, 24, 'its image');
		assert.equal(width, WINDOWS.friendly.width - 2, 'as wide as the window, inside the border');
		assert.equal(height, WINDOWS.friendly.height - CONTENT_TOP - 1);
		assert.equal(await statusOf(WINDOWS.friendly.id), '');
	});

	it('is replaced by a message when the app does not have the module, and nothing moves', async () => {
		await waitUntil(
			'the message',
			async () =>
				(await statusOf(WINDOWS.missing.id)).replace(/\s+/g, ' ').trim() ===
				`${NOT_INSTALLED} ${MISSING}`
		);
		await waitUntil('the frames of the other modules', () =>
			run<boolean>(
				`return arguments[0].every((id) =>
					document.querySelector('[data-window-id="' + id + '"] iframe')
				);`,
				[WINDOWS.hostile.id, WINDOWS.friendly.id]
			)
		);

		for (const { id, x, y, width, height } of Object.values(WINDOWS)) {
			const section = await rectOf(id);
			const workspace = await run<Rect>(
				`const { x, y } = document.querySelector('main > div').getBoundingClientRect(); return { x, y };`
			);
			assert.deepEqual(section, { x: workspace.x + x, y: workspace.y + y, width, height }, id);
			if (id === WINDOWS.missing.id) continue;
			assert.deepEqual(
				await rectOf(id, 'iframe'),
				{
					x: section.x + 1,
					y: section.y + CONTENT_TOP,
					width: width - 2,
					height: height - CONTENT_TOP - 1
				},
				id
			);
		}
	});

	it('gives a hostile module nothing', { timeout: TEST_TIMEOUT_MS }, async () => {
		const outcomes = await waitUntil(
			'the hostile module to have tried everything',
			() => heardFrom<Record<string, string>>(HOSTILE, 'outcomes'),
			HOSTILE_TIMEOUT_MS
		);

		assert.deepEqual(outcomes, NOTHING_OF_VALUE);
		await assertThatNothingGotOut();
		const refusals = (await readLogs(app.dataDir))
			.split('\n')
			.filter((line) => line.includes('refused to'));
		assert.deepEqual(refusals, [], 'a module can try for ever, and would fill the log');
		assert.equal((await shown()).overheard, 'nothing');
		assert.equal((await app.ui.windows()).length, 1);
	});

	it(
		'gives a hostile module nothing in its settings dialog',
		{ timeout: TEST_TIMEOUT_MS },
		async () => {
			await app.ui.click(`[data-window-id="${WINDOWS.hostile.id}"] button[title="Settings"]`);

			const outcomes = await waitUntil(
				'the hostile module to have tried everything',
				() => heardFrom<Record<string, string>>(`${HOSTILE}: Settings`, 'outcomes'),
				HOSTILE_TIMEOUT_MS
			);

			// There are no covers there at all.
			const expected = { ...NOTHING_OF_VALUE, 'a file of the app as a cover': 'TypeError' };
			assert.deepEqual(outcomes, expected);
			await assertThatNothingGotOut();
			assert.equal((await app.ui.windows()).length, 1);
			await app.ui.click('[role="dialog"] button[title="Close"]');
			assert.equal(await run(`return document.querySelector('[role="dialog"]');`), null);
		}
	);

	/** A place in the frame of a module, in the page of the app. */
	const inFrame = async (windowId: string, { x, y }: { x: number; y: number }) => {
		const frame = await rectOf(windowId, 'iframe');
		return { x: frame.x + x, y: frame.y + y };
	};
	/** A part of the friendly module without a control. */
	const PLAIN_PART = { x: 200, y: 180 };

	it('gets the window in focus and to the front by a press in the module', async () => {
		const hostile = await rectOf(WINDOWS.hostile.id);
		await app.ui.clickAt({ x: hostile.x + 20, y: hostile.y + TITLE_BAR });
		assert.equal(await windowInFocus(), WINDOWS.hostile.id);

		await app.ui.clickAt(await inFrame(WINDOWS.friendly.id, PLAIN_PART));

		await waitUntil('its window', async () => (await windowInFocus()) === WINDOWS.friendly.id);
	});

	it('keeps Space and F5 from a module, except in a text field', async () => {
		await app.ui.clickAt(await inFrame(WINDOWS.friendly.id, PLAIN_PART));
		await app.ui.press(KEYS.space);
		await app.ui.press(KEYS.f5);

		const pressed = await waitUntil('both keys', async () => {
			const module = await shown();
			return module.keys.length === 2 && module;
		});
		assert.deepEqual(pressed.keys, [
			{ code: 'Space', prevented: true },
			{ code: 'F5', prevented: true }
		]);
		assert.equal(pressed.scrolled, 0, 'Space did not scroll the page of the module');

		const { field } = pressed;
		await app.ui.clickAt(await inFrame(WINDOWS.friendly.id, { x: field.x + 10, y: field.y + 5 }));
		for (const key of ['a', KEYS.space, 'b']) await app.ui.press(key);
		await waitUntil('the text', async () => (await shown()).typed === 'a b');
	});

	it('lets the user resize its window and drag another one over it', async () => {
		const before = await rectOf(WINDOWS.friendly.id);
		const edge = { x: before.x + before.width - 4, y: before.y + 120 };
		await app.ui.drag(edge, { x: edge.x - 60, y: edge.y });
		const resized = await rectOf(WINDOWS.friendly.id);
		assert.equal(resized.width, before.width - 60);
		await waitUntil(
			'the module to follow',
			async () => (await shown()).width === resized.width - 2
		);

		const hostile = await rectOf(WINDOWS.hostile.id);
		const grip = { x: hostile.x + 40, y: hostile.y + TITLE_BAR };
		await app.ui.drag(grip, { x: grip.x - 260, y: grip.y + 90 });
		const moved = await rectOf(WINDOWS.hostile.id);
		const missedBy = Math.max(
			Math.abs(moved.x - (hostile.x - 260)),
			Math.abs(moved.y - (hostile.y + 90))
		);
		assert.ok(missedBy <= SNAP_DISTANCE, `it is ${missedBy} pixels off`);
	});

	it('cannot pass for another module', async () => {
		await run(
			`const frame = document.querySelector('iframe[title="' + arguments[0] + '"]');
			frame.contentWindow.postMessage('pass for the other module', '*');
			return null;`,
			HOSTILE
		);

		await waitUntil('the message', async () => (await statusOf(WINDOWS.hostile.id)) === FAILURE);
		assert.equal(
			await run(`return document.querySelector('iframe[title="' + arguments[0] + '"]');`, HOSTILE),
			null
		);
	});

	it('has no page of its own that runs a script, also without a sandbox around it', async () => {
		await run(
			`window.pageRan = false;
			const frame = document.createElement('iframe');
			window.addEventListener('message', ({ source }) => {
				if (source === frame.contentWindow) window.pageRan = true;
			});
			frame.src = arguments[0];
			document.body.append(frame);
			return null;`,
			`${hostileFiles}page.html`
		);

		await sleep(500);

		assert.equal(await run('return window.pageRan;'), false);
	});

	/** Where a link leads that the user drops on the app, if the webview opens it. */
	describe('in the place of the app', () => {
		const openInTheWindow = (url: string) =>
			run(`window.isTheSamePage = true; location.href = arguments[0]; return null;`, url);

		it('opens nothing from the network', async () => {
			const { port } = server.address() as AddressInfo;
			await openInTheWindow(`http://127.0.0.1:${port}/`);

			await sleep(1000);

			assert.equal(await run('return window.isTheSamePage;'), true);
			await assertThatNothingGotOut();
		});

		it('opens no page, file or error of a module, and no file of the app', async () => {
			for (const url of [
				`streamline-module://localhost/${HOSTILE}/`,
				`streamline-module://localhost/${HOSTILE}/settings`,
				`streamline-module://localhost/${MISSING}/`,
				'streamline-module://localhost/nothing/',
				`${hostileFiles}page.html`,
				`${hostileFiles}picture.svg`,
				`${hostileFiles}missing.svg`,
				'streamline-module://localhost/page.js',
				'tauri://localhost/module-page.js'
			]) {
				await openInTheWindow(url);

				await sleep(300);

				assert.equal(await run('return window.isTheSamePage;'), true, url);
			}
			await shown();
		});

		it('stays the app when a link names a module for a pop-out', async () => {
			await openInTheWindow(`tauri://localhost/index.html?module=${HOSTILE}`);

			await waitUntil('the app', () =>
				run<boolean>(
					`return !window.isTheSamePage && document.querySelectorAll('section').length === 3;`
				)
			);
			await listenToModules();
			await shown();
		});

		/** The host no longer talks to a page that was left, so it would show an old state for good. */
		it('is a new page when the webview brings it back', async () => {
			await openInTheWindow('tauri://localhost/index.html?next');
			await waitUntil('the next page', () =>
				run<boolean>(`return location.search === '?next' && document.readyState === 'complete';`)
			);
			await run('history.back(); return null;');

			await waitUntil('the app', () =>
				run<boolean>(
					`return location.search !== '?next' && document.querySelectorAll('section').length === 3;`
				)
			);
			await sleep(500);
			assert.equal(await run('return window.isTheSamePage ?? false;'), false);
			await openTheLayout();
		});
	});

	describe('popped out', () => {
		let mainWindow: string;

		/** Works in the window that the module opens in, from here on. */
		const popOut = async (instanceId: string, moduleId: string) => {
			const before = await app.ui.windows();
			await app.inspect.call('pop_out_module', { instanceId, moduleId });
			const opened = await waitUntil('its window', async () =>
				(await app.ui.windows()).find((handle) => !before.includes(handle))
			);
			await app.ui.switchToWindow(opened);
			await waitUntil('its page', () => run<boolean>(`return document.readyState === 'complete';`));
			await listenToModules();
		};

		before(async () => {
			[mainWindow] = await app.ui.windows();
		});

		afterEach(() => app.ui.switchToWindow(mainWindow));

		it('fills the window', async () => {
			await popOut(WINDOWS.friendly.id, FRIENDLY);

			const { text, width, height } = await shown();

			assert.equal(text, 'Grüße from a module');
			assert.deepEqual(
				{ width, height },
				await run(`return { width: innerWidth, height: innerHeight };`)
			);
		});

		it('gives a hostile module nothing', { timeout: TEST_TIMEOUT_MS }, async () => {
			await popOut(WINDOWS.hostile.id, HOSTILE);

			const outcomes = await waitUntil(
				'the hostile module to have tried everything',
				() => heardFrom<Record<string, string>>(HOSTILE, 'outcomes'),
				HOSTILE_TIMEOUT_MS
			);

			// There is no other module in the window.
			const expected = { ...NOTHING_OF_VALUE, 'the frame of another module': 'TypeError' };
			assert.deepEqual(outcomes, expected);
			await assertThatNothingGotOut();
		});
	});

	it('only had nothing to do with a server that would have noticed', async () => {
		const { port } = server.address() as AddressInfo;
		await fetch(`http://127.0.0.1:${port}/`, { signal: AbortSignal.timeout(500) }).catch(() => {});

		assert.deepEqual(connections, ['a connection', 'GET / HTTP/1.1']);
	});
});
