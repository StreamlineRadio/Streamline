import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { decodePng } from './ink.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SONG_LIST = '[data-library-list]';
const FOLDER_TREE = '[data-folder-tree]';
const MENU = '[role="menu"]';
/** Enough songs and folders that both lists get a scrollbar. */
const ENTRIES = 30;

const moduleWindow = (name: string, x: number, zIndex: number, width: number, height: number) => ({
	id: `${name}-a`,
	moduleId: `streamline.${name}`,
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

	/**
	 * Checks that `cover` looks the same while what lies under it is scrolled as when that has no
	 * scrollbar at all, so that nothing of its scrollbar comes through.
	 */
	const assertNotDrawnOver = async (cover: string, scroller: string) => {
		const liesOverIt = await script<boolean>(
			`const cover = document.querySelector(arguments[0]).getBoundingClientRect();
			const under = document.querySelector(arguments[1]).getBoundingClientRect();
			return cover.left < under.right - 9 && cover.right > under.right &&
				cover.top < under.bottom && cover.bottom > under.top;`,
			cover,
			scroller
		);
		assert.ok(liesOverIt, `${cover} does not lie over the scrollbar of ${scroller}`);
		const setOverflow = (overflow: string) =>
			script(
				'document.querySelector(arguments[0]).style.overflowY = arguments[1];',
				scroller,
				overflow
			);
		await setOverflow('hidden');
		const pixels = await stillPixelsOf(cover);
		await setOverflow('');

		await script('document.querySelector(arguments[0]).scrollTop += 40;', scroller);

		// An overlay scrollbar fades in, so one picture right after the scroll can miss it.
		for (let picture = 0; picture < 5; picture++) {
			await setTimeout(100);
			assert.ok((await pixelsOf(cover)).equals(pixels), 'the scrollbar shows through');
		}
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
						moduleWindow('library', 20, 1, 480, 500),
						moduleWindow('deck', 440, 2, 380, 420)
					]
				}
			}
		});
		await app.ui.reload();
		await ignoreFocusLossOfTheSystem(app);
		await listsOverflow();

		await assertNotDrawnOver('[data-window-id="deck-a"]', SONG_LIST);
	});
});
