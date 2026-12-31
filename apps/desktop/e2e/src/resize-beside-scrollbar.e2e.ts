import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, beforeEach, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { packModule } from './module-package.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const PLUGIN = 'com.example.scroll';
/** A page that scrolls. The test can't look into its frame, so the page says how far it is. */
const PLUGIN_UI = `
for (let row = 1; row <= 80; row++) {
	const line = document.createElement('p');
	line.textContent = 'row ' + row;
	document.querySelector('#module').append(line);
}
addEventListener('scroll', () => parent.postMessage({ scrolledTo: scrollY }, '*'));
export const mount = () => {};
`;
const ENCODERS = 6;

const moduleWindow = (
	id: string,
	x: number,
	width: number,
	height: number,
	moduleId = `streamline.${id}`
) => ({
	id,
	moduleId,
	title: id,
	x,
	y: 20,
	width,
	height,
	zIndex: 1,
	minimized: false,
	settingsJson: '{}'
});

/** Everything in these scrolls, but for `tall`. */
const WINDOWS = [
	moduleWindow('encoders', 20, 380, 260),
	moduleWindow('local-output', 420, 260, 150),
	moduleWindow('plugin', 700, 260, 260, PLUGIN),
	moduleWindow('tall', 980, 280, 640, 'streamline.encoders')
];
const SCROLLERS: Record<string, string> = {
	encoders: '[data-encoder-list]',
	'local-output': '[data-local-output]'
};

describe('the edge of a window beside a scrollbar', { skip: process.platform !== 'linux' }, () => {
	let app: RunningApp;

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const rpc = (command: string, args: object) => app.inspect.call('rpc', { command, args });

	const stateOf = (id: string) =>
		run<{ right: number; top: number; width: number; scrolled: number }>(
			`const moduleWindow = document.querySelector('[data-window-id="' + arguments[0] + '"]');
			const { right, top, width } = moduleWindow.getBoundingClientRect();
			const scroller = arguments[1] && moduleWindow.querySelector(arguments[1]);
			return { right, top, width, scrolled: scroller ? scroller.scrollTop : window.pageScrolledTo };`,
			id,
			SCROLLERS[id] ?? null
		);

	/** The nth pixel from the right, beside what scrolls and high enough to be on the thumb. */
	const edgePixel = async (id: string, nth: number) => {
		const { right, top } = await stateOf(id);
		const isEncoders = id === 'encoders' || id === 'tall';
		return { x: right - nth, y: top + (isEncoders ? 96 : 50) };
	};

	/** Goes there as a hand does, so not from outside of the window in one step. */
	const dragFrom = async (id: string, nth: number, by: { x: number; y: number }) => {
		const from = await edgePixel(id, nth);
		await app.ui.movePointer({ x: from.x - 40, y: from.y }, 0);
		await app.ui.movePointer(from, 100);
		await app.ui.drag(from, { x: from.x + by.x, y: from.y + by.y });
	};

	const assertResizes = async (id: string, nth: number) => {
		const { width } = await stateOf(id);
		await dragFrom(id, nth, { x: -30, y: 20 });
		await waitUntil(`${id} to follow the pointer`, async () => {
			const now = await stateOf(id);
			return Math.abs(now.width - (width - 30)) <= 1 && now.scrolled === 0;
		});
	};

	const assertScrolls = async (id: string, nth: number) => {
		const { width } = await stateOf(id);
		await dragFrom(id, nth, { x: -30, y: 20 });
		await waitUntil(`${id} to scroll`, async () => (await stateOf(id)).scrolled > 0);
		assert.equal((await stateOf(id)).width, width);
	};

	before(
		async () => {
			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
			const packageFile = path.join(app.dataDir, `${PLUGIN}.slplugin`);
			await writeFile(packageFile, packModule(PLUGIN, { 'index.js': PLUGIN_UI }));
			await app.inspect.call('load_module', { path: packageFile });
			for (let index = 1; index <= ENCODERS; index++) {
				await rpc('encoder_save', {
					encoder: {
						name: `Encoder ${index}`,
						encoderId: `encoder-${index}`,
						bitrateKbps: 128,
						sampleRate: 48_000,
						channels: 2,
						host: 'localhost',
						port: 8123,
						tls: false,
						mount: `/encoder-${index}`,
						username: null,
						publicListing: false,
						streamName: null,
						description: null,
						genre: null,
						url: null
					}
				});
			}
			await rpc('settings_set', { key: 'ui.snapWindows', value: false });
			await app.ui.resizeWindow(1280, 800);
		},
		{ timeout: 120_000 }
	);

	after(() => app?.stop());

	beforeEach(async () => {
		await rpc('layout_save', {
			layout: {
				id: 'main',
				name: 'Main',
				isActive: true,
				createdAt: 0,
				updatedAt: 0,
				instances: WINDOWS
			}
		});
		await app.ui.reload();
		await waitUntil(
			'the windows, with something to scroll in them',
			() =>
				run<boolean>(
					`const frame = document.querySelector('[data-window-id="plugin"] iframe');
					return !!frame && !frame.classList.contains('invisible') &&
						Object.entries(arguments[0]).every(([id, selector]) => {
							const scroller = document.querySelector('[data-window-id="' + id + '"] ' + selector);
							return !!scroller && scroller.scrollHeight > scroller.clientHeight;
						});`,
					SCROLLERS
				),
			SHELL_TIMEOUT_MS
		);
		await run(
			`window.pageScrolledTo = 0;
			window.addEventListener('message', ({ data }) => {
				if (data?.scrolledTo !== undefined) window.pageScrolledTo = data.scrolledTo;
			});
			return null;`
		);
	});

	for (const id of Object.keys(SCROLLERS)) {
		it(`resizes ${id} by its 4 outer pixels, and scrolls it by the rest of the scrollbar`, async () => {
			await assertResizes(id, 1);
			await assertResizes(id, 4);
			await assertScrolls(id, 5);
		});
	}

	it('resizes the window of a plugin by its 7 outer pixels, and leaves the rest to the page', async () => {
		await assertResizes('plugin', 7);
		await assertScrolls('plugin', 8);
	});

	it('resizes by 7 pixels where the scrollbar has nothing to scroll', async () => {
		await assertResizes('tall', 7);
	});

	it('still scrolls with the wheel, and shows the arrows of a resize', async () => {
		const at = await edgePixel('encoders', 3);
		await app.ui.movePointer({ x: at.x - 40, y: at.y }, 0);
		await app.ui.movePointer(at, 100);

		await waitUntil('the arrows', () =>
			run<boolean>(
				`const under = document.elementFromPoint(arguments[0].x, arguments[0].y);
				// Over a scrollbar the browser shows the plain pointer, whatever the style says.
				return under.matches('[data-resize-edge]') && getComputedStyle(under).cursor === 'ew-resize';`,
				at
			)
		);
		await app.ui.wheel(at, 60);

		await waitUntil('the list to scroll', async () => (await stateOf('encoders')).scrolled > 0);
	});

	it('moves nothing when the pointer comes to the edge', async () => {
		const places = () =>
			run<number[][]>(
				`return [...document.querySelectorAll('[data-window-id] *:not([data-resize-edge])')].map((element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return [x, y, width, height];
				});`
			);
		const placesBefore = await places();

		for (const id of ['encoders', 'local-output', 'tall']) {
			await app.ui.movePointer(await edgePixel(id, 3), 100);

			assert.deepEqual(await places(), placesBefore);
		}
	});
});
