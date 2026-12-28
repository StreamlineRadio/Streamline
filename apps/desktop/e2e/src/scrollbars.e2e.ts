import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { decodePng } from './ink.ts';
import { packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SONG_LIST = '[data-library-list]';
const FOLDER_TREE = '[data-folder-tree]';
const MENU = '[role="menu"]';
/** Enough songs and folders that both lists get a scrollbar. */
const ENTRIES = 30;
const PLUGIN = 'com.example.scroll';
const PLUGIN_FRAME = `iframe[title="${PLUGIN}"]`;
/** A page that scrolls. The test can't reach into its frame, so the page does what it is told. */
const PLUGIN_UI = `
for (let row = 1; row <= 80; row++) {
	const line = document.createElement('p');
	line.textContent = 'row ' + row;
	document.querySelector('#module').append(line);
}
addEventListener('message', ({ data: [what, value] }) => {
	if (what === 'background') document.body.style.background = value;
	else if (what === 'overflow') document.documentElement.style.overflowY = value;
	else scrollBy(0, value);
});
export const mount = () => {};
`;

/** What the test does with what lies under a cover. */
interface Scrolling {
	hide: () => Promise<unknown>;
	show: () => Promise<unknown>;
	scroll: () => Promise<unknown>;
}

const moduleWindow = (
	name: string,
	x: number,
	zIndex: number,
	width: number,
	height: number,
	moduleId = `streamline.${name}`
) => ({
	id: `${name}-a`,
	moduleId,
	title: name,
	x,
	y: 20,
	width,
	height,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

describe('the scrollbars', { skip: process.platform !== 'linux' }, () => {
	let app: RunningApp;

	const script = <T>(body: string, ...args: unknown[]) => app.ui.executeScript<T>(body, ...args);

	const waitFor = (description: string, condition: string, ...args: unknown[]) =>
		waitUntil(description, () => script<boolean>(`return ${condition};`, ...args));

	const listsOverflow = () =>
		waitFor(
			'both lists to overflow',
			`arguments[0].every((selector) => {
				const scroller = document.querySelector(selector);
				return !!scroller && scroller.scrollHeight > scroller.clientHeight + 100;
			})`,
			[SONG_LIST, FOLDER_TREE]
		);

	/** An element without its rim: its round corners show what lies under it, which may scroll. */
	const pixelsOf = async (selector: string) => {
		const picture = decodePng(await app.ui.screenshot(selector));
		const rim = 10;
		return Buffer.concat(
			Array.from({ length: picture.height - 2 * rim }, (_, line) => {
				const start = (line + rim) * picture.width;
				return picture.pixels.subarray(
					(start + rim) * picture.channels,
					(start + picture.width - rim) * picture.channels
				);
			})
		);
	};

	/** The pixels of an element, once two pictures in a row are the same. */
	const stillPixelsOf = async (selector: string) => {
		let pixels = await pixelsOf(selector);
		await waitUntil(`${selector} to stand still`, async () => {
			const next = await pixelsOf(selector);
			const isStill = next.equals(pixels);
			pixels = next;
			return isStill;
		});
		return pixels;
	};

	const scrollingOf = (scroller: string): Scrolling => {
		const setOverflow = (overflow: string) =>
			script(
				'document.querySelector(arguments[0]).style.overflowY = arguments[1];',
				scroller,
				overflow
			);
		return {
			hide: () => setOverflow('hidden'),
			show: () => setOverflow(''),
			scroll: () => script('document.querySelector(arguments[0]).scrollTop += 40;', scroller)
		};
	};

	/**
	 * Checks that `cover` looks the same while what lies under it is scrolled as when that has no
	 * scrollbar at all, so that nothing of its scrollbar comes through.
	 */
	const assertNotDrawnOver = async (
		cover: string,
		under: string,
		{ hide, show, scroll } = scrollingOf(under)
	) => {
		const liesOverIt = await script<boolean>(
			`const cover = document.querySelector(arguments[0]).getBoundingClientRect();
			const under = document.querySelector(arguments[1]).getBoundingClientRect();
			return cover.left < under.right - 9 && cover.right > under.right &&
				cover.top < under.bottom && cover.bottom > under.top;`,
			cover,
			under
		);
		assert.ok(liesOverIt, `${cover} does not lie over the scrollbar of ${under}`);
		await hide();
		const pixels = await stillPixelsOf(cover);
		await show();

		await scroll();

		// An overlay scrollbar fades in, so one picture right after the scroll can miss it.
		for (let picture = 0; picture < 5; picture++) {
			await setTimeout(100);
			assert.ok((await pixelsOf(cover)).equals(pixels), 'the scrollbar shows through');
		}
	};

	/** Checks that what is in `scroller` keeps its place and width when it starts to scroll. */
	const assertStillWhenItStartsToScroll = async (scroller: string) => {
		const state = () =>
			script<[boolean, number, number]>(
				`const scroller = document.querySelector(arguments[0]);
				const { x, width } = scroller.firstElementChild.getBoundingClientRect();
				return [scroller.scrollHeight > scroller.clientHeight, x, width];`,
				scroller
			);
		const [scrolls, x, width] = await state();
		assert.equal(scrolls, false);

		await script(
			`const more = document.createElement('div');
			more.style.minHeight = '100vh';
			document.querySelector(arguments[0]).append(more);`,
			scroller
		);

		assert.deepEqual(await state(), [true, x, width], scroller);
	};

	const showWindows = async (...instances: ReturnType<typeof moduleWindow>[]) => {
		await app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: {
					id: 'main',
					name: 'Main',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances
				}
			}
		});
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
	};

	const tellPage = (what: 'background' | 'overflow' | 'scrollBy', value: string | number) =>
		script(
			'document.querySelector(arguments[0]).contentWindow.postMessage(arguments[1], "*");',
			PLUGIN_FRAME,
			[what, value]
		);

	const showPlugin = async (...others: ReturnType<typeof moduleWindow>[]) => {
		const packageFile = path.join(app.dataDir, `${PLUGIN}.slplugin`);
		await writeFile(packageFile, packModule(PLUGIN, { 'index.js': PLUGIN_UI }));
		await app.inspect.call('load_module', { path: packageFile });
		await showWindows(moduleWindow('scroll', 20, 1, 480, 500, PLUGIN), ...others);
		await waitFor(
			'the page of the module',
			'!!document.querySelector(arguments[0])',
			`${PLUGIN_FRAME}:not(.invisible)`
		);
	};

	/** The colors beside the content of the page of the module, where its scrollbar is. */
	const colorsBesidePage = async () => {
		const picture = decodePng(await app.ui.screenshot(PLUGIN_FRAME));
		const colors = new Set<string>();
		// The bottom corner of the window is round.
		for (let y = 0; y < picture.height - 12; y++) {
			for (let x = picture.width - 9; x < picture.width; x++) {
				const at = (y * picture.width + x) * picture.channels;
				colors.add(picture.pixels.toString('hex', at, at + 3));
			}
		}
		return [...colors];
	};

	/** Opens the context menu of a list with its left padding on top of the scrollbar. */
	const openMenuOverScrollbar = async (scroller: string, row: string) => {
		await script(
			`const scroller = document.querySelector(arguments[0]);
			const { top, right } = scroller.getBoundingClientRect();
			scroller.querySelector(arguments[1]).dispatchEvent(new MouseEvent('contextmenu', {
				bubbles: true, cancelable: true, view: window, button: 2,
				clientX: right - 10, clientY: top + 20
			}));`,
			scroller,
			row
		);
		await waitFor('the menu to open', '!!document.querySelector(arguments[0])', MENU);
	};

	/** How many colors the worst line of the menu's left padding has. A scrollbar adds some. */
	const colorsInPadding = async () => {
		const picture = decodePng(await app.ui.screenshot(MENU));
		let most = 0;
		for (let y = 8; y < picture.height - 8; y++) {
			const colors = new Set<string>();
			for (let x = 2; x < 11; x++) {
				const at = (y * picture.width + x) * picture.channels;
				colors.add(picture.pixels.toString('hex', at, at + picture.channels));
			}
			most = Math.max(most, colors.size);
		}
		return most;
	};

	before(async () => {
		app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null' } });
		await ignoreFocusLossOfTheSystem(app);
		const songs = path.join(app.dataDir, 'songs');
		await mkdir(songs);
		const paths = Array.from({ length: ENTRIES }, (_, index) =>
			path.join(songs, `Song ${index + 1}.wav`)
		);
		for (const song of paths) await writeFile(song, silentWav(1));
		await app.inspect.call('drop_files', { paths });
		await app.inspect.call('rpc', {
			command: 'library_add',
			args: {
				request: {
					paths,
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					choices: []
				}
			}
		});
		for (let index = 1; index <= ENTRIES; index++) {
			await app.inspect.call('rpc', {
				command: 'library_create_folder',
				args: { parentId: null, name: `Folder ${index}` }
			});
		}
		await listsOverflow();
	});

	after(() => app.stop());

	for (const [name, scroller, row] of [
		['the list of songs', SONG_LIST, 'li button'],
		['the list of folders', FOLDER_TREE, '[data-folder-row]']
	]) {
		it(`do not show through the context menu of ${name}`, async () => {
			await openMenuOverScrollbar(scroller, row);

			await script('document.querySelector(arguments[0]).scrollTop += 40;', scroller);

			assert.equal(await colorsInPadding(), 1);

			await app.ui.press(KEYS.escape);
			await waitFor('the menu to close', '!document.querySelector(arguments[0])', MENU);
		});
	}

	it('leave the rows of a list where they are when the list stops scrolling', async () => {
		const place = () =>
			script<number[]>(
				`const list = document.querySelector(arguments[0]);
				list.scrollTop = 0;
				const { x, y, width } = list.querySelector('li').getBoundingClientRect();
				return [x, y, width];`,
				SONG_LIST
			);
		const search = (text: string) =>
			script(
				`const field = document.querySelector('input[type="search"]');
				field.value = arguments[0];
				field.dispatchEvent(new Event('input', { bubbles: true }));`,
				text
			);
		const withScrollbar = await place();

		await search('Song 30');
		await waitFor(
			'the one song',
			`document.querySelectorAll(arguments[0] + ' li').length === 1`,
			SONG_LIST
		);

		assert.deepEqual(await place(), withScrollbar);

		await search('');
		await listsOverflow();
	});

	it('of a dialog do not show through a dialog above it', async () => {
		await script(`document.querySelector('button[title="Add encoder"]').click();`);
		await waitFor('the new encoder', `!!document.querySelector('[role="dialog"]')`);
		await script(
			`document.querySelector('[role="dialog"] .overflow-y-auto').setAttribute('data-under', '');
			document.querySelector('[data-window-id] button[title="Settings"]').click();`
		);
		await waitFor('the settings', `document.querySelectorAll('[role="dialog"]').length === 2`);
		await script(
			`[...document.querySelectorAll('[role="dialog"]')]
				.find((dialog) => !dialog.querySelector('[data-under]'))
				.setAttribute('data-cover', '');`
		);

		await assertNotDrawnOver('[data-cover]', '[data-under]');
	});

	it('of a window do not show through a window above it', async () => {
		await showWindows(
			moduleWindow('library', 20, 1, 480, 500),
			moduleWindow('deck', 440, 2, 380, 420)
		);
		await listsOverflow();

		await assertNotDrawnOver('[data-window-id="deck-a"]', SONG_LIST);
	});

	it('leave what is in a module or a dialog where it is when that starts to scroll', async () => {
		await showWindows(
			moduleWindow('library', 20, 1, 480, 500),
			moduleWindow('local-output', 520, 2, 380, 300)
		);
		const output = '[data-window-id="local-output-a"] .p-3';
		await waitFor('the local output', '!!document.querySelector(arguments[0])', `${output} select`);

		await assertStillWhenItStartsToScroll(output);

		await script(
			`document.querySelector('[data-window-id="library-a"] button[title="Settings"]').click();`
		);
		await waitFor('the settings', `!!document.querySelector('[role="dialog"]')`);
		await assertStillWhenItStartsToScroll('[role="dialog"] .overflow-y-auto');
	});

	it('do not show on a list of bitrates that fits', async () => {
		await showWindows(moduleWindow('encoders', 20, 1, 380, 420));
		await waitFor('the encoders', `!!document.querySelector('button[title="Add encoder"]')`);
		await script(`document.querySelector('button[title="Add encoder"]').click();`);
		await waitFor('the new encoder', `!!document.querySelector('[role="combobox"]')`);

		await script(`document.querySelector('[role="combobox"]').focus();`);
		await waitFor('the bitrates', `!!document.querySelector('[role="listbox"]')`);

		assert.ok(
			await script(
				`const list = document.querySelector('[role="listbox"]');
				return list.scrollHeight <= list.clientHeight;`
			)
		);
	});

	it('are calm in the page of a module, on its own dark or light background', async () => {
		await showPlugin();

		for (const background of ['1d2b33', 'e8eef1']) {
			await tellPage('background', `#${background}`);
			await tellPage('scrollBy', 40);

			// The thumb of an overlay scrollbar fades a few seconds after the scroll.
			await waitUntil(
				`nothing but #${background} beside the page`,
				async () => (await colorsBesidePage()).every((color) => color === background),
				15_000
			);
		}
	});

	it('of the page of a module do not show through a window above it', async () => {
		await showPlugin(moduleWindow('deck', 440, 2, 380, 420));

		await assertNotDrawnOver('[data-window-id="deck-a"]', PLUGIN_FRAME, {
			hide: () => tellPage('overflow', 'hidden'),
			show: () => tellPage('overflow', ''),
			scroll: () => tellPage('scrollBy', 40)
		});
	});
});
