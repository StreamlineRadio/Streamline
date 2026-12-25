import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const ALL_MEDIA = 'all-media';
const LIBRARY = '[data-window-id="library-a"]';
const SONGS = `${LIBRARY} [data-library-list] li`;
const FOLDERS = `${LIBRARY} nav`;
const DIALOG = '[role="dialog"]';

type Place = { x: number; y: number; width: number; height: number };
/** The key code of Escape for WebDriver. */
const ESCAPE = '\uE00C';

interface Language {
	name: string;
	locale: string;
	cancel: string;
	removeFromFolder: string;
	removeFromLibrary: string;
}

const LANGUAGES: Language[] = [
	{
		name: 'English',
		locale: 'en_GB.UTF-8',
		cancel: 'Cancel',
		removeFromFolder: 'Remove from this folder',
		removeFromLibrary: 'Remove from the library'
	},
	{
		name: 'Dutch',
		locale: 'nl_NL.UTF-8',
		cancel: 'Annuleren',
		removeFromFolder: 'Uit deze map halen',
		removeFromLibrary: 'Uit de bibliotheek halen'
	}
];

for (const language of LANGUAGES) {
	describe(`the questions of the library in the app, in ${language.name}`, () => {
		let app: RunningApp;

		const texts = (selector: string) =>
			app.ui.executeScript<string[]>(
				'return [...document.querySelectorAll(arguments[0])].map((element) => element.textContent.trim())',
				selector
			);

		const middleOfText = (selector: string, text: string) =>
			app.ui.executeScript<{ x: number; y: number } | null>(
				`const found = [...document.querySelectorAll(arguments[0])]
					.find((element) => element.textContent.trim() === arguments[1]);
				if (!found) return null;
				const { x, y, width, height } = found.getBoundingClientRect();
				return { x: x + width / 2, y: y + height / 2 };`,
				selector,
				text
			);

		const clickText = async (selector: string, text: string) => {
			await waitUntil(`${text} in ${selector}`, () => middleOfText(selector, text));
			await dialogsArePlaced(app.ui);
			const middle = await waitUntil(`${text} in ${selector}`, () => middleOfText(selector, text));
			await app.ui.clickAt(middle);
		};

		/** A right click by an event the page dispatches, as the other library tests do. */
		const rightClickSong = async () => {
			const clicked = await waitUntil('the song', () =>
				app.ui.executeScript<boolean>(
					`const found = document.querySelector(arguments[0] + ' button');
					if (!found) return false;
					const { x, y, width, height } = found.getBoundingClientRect();
					found.dispatchEvent(new MouseEvent('contextmenu', {
						bubbles: true, cancelable: true, view: window, button: 2,
						clientX: x + width / 2, clientY: y + height / 2
					}));
					return true;`,
					SONGS
				)
			);
			assert.ok(clicked);
		};

		/** The buttons of the dialog that show less than their text, which is cut off with an ellipsis. */
		const cutButtons = () =>
			app.ui.executeScript<string[]>(
				`return [...document.querySelectorAll(arguments[0] + ' button')]
					.filter((button) => button.scrollWidth > button.clientWidth)
					.map((button) => button.textContent.trim());`,
				DIALOG
			);

		/** The buttons with a text: the one that closes the dialog has only an icon. */
		/** The chevron of the folder Show, and where its row and the buttons in it are. */
		const showRow = () =>
			app.ui.executeScript<{ expanded: string | null; icon: string | null; places: Place[] }>(
				`const row = [...document.querySelectorAll(arguments[0] + ' li')]
					.find((item) => item.querySelector('[data-folder-row]')?.textContent.trim() === 'Show');
				const chevron = row.querySelector('button[aria-expanded]');
				const place = (element) => {
					const { x, y, width, height } = element.getBoundingClientRect();
					return { x, y, width, height };
				};
				return {
					expanded: chevron.getAttribute('aria-expanded'),
					icon: chevron.querySelector('svg').getAttribute('data-icon'),
					places: [row, ...row.querySelectorAll('button')].map(place)
				};`,
				FOLDERS
			);

		const toggleShow = async (expanded: string) => {
			await app.ui.click(`${FOLDERS} button[aria-expanded]`);
			await waitUntil(
				`Show to be ${expanded}`,
				async () => (await showRow()).expanded === expanded
			);
		};

		const dialogButtons = async () => (await texts(`${DIALOG} button`)).filter(Boolean);

		const askFromSongMenu = async (item: string) => {
			await rightClickSong();
			await clickText('[role="menuitem"]', item);
			await waitUntil('the question', async () => (await texts(DIALOG)).length > 0);
		};

		afterEach(async () => {
			if ((await texts(DIALOG)).length === 0) return;
			await app.ui.press(ESCAPE);
			await waitUntil('the dialog to close', async () => (await texts(DIALOG)).length === 0);
		});

		before(
			async () => {
				app = await startApp({
					environment: {
						STREAMLINE_AUDIO_BACKEND: 'null',
						LC_ALL: language.locale,
						LANGUAGE: language.locale.slice(0, 2)
					}
				});
				const music = path.join(app.dataDir, 'music');
				await mkdir(music);
				await writeFile(path.join(music, 'Help.wav'), silentWav(30));
				await waitUntil(
					'the heading',
					async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
					SHELL_TIMEOUT_MS
				);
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
									width: 600,
									height: 560,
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
					'the folders',
					async () => (await texts(`${FOLDERS} button`)).length > 0,
					SHELL_TIMEOUT_MS
				);
				const paths = [path.join(music, 'Help.wav')];
				await app.inspect.call('drop_files', { paths });
				await app.inspect.call('rpc', {
					command: 'library_add',
					args: {
						request: {
							paths,
							folderId: ALL_MEDIA,
							beforeEntryId: null,
							keepSubfolders: false,
							asFolders: false,
							choices: []
						}
					}
				});
				await waitUntil('the song', async () => (await texts(SONGS)).length === 1);
				const folderId = await app.inspect.call<string>('rpc', {
					command: 'library_create_folder',
					args: { parentId: null, name: 'Show' }
				});
				await app.inspect.call('rpc', {
					command: 'library_create_folder',
					args: { parentId: folderId, name: 'Jingles' }
				});
				const { items } = await app.inspect.call<{ items: { entryId: number }[] }>('rpc', {
					command: 'library_page',
					args: { folderId: ALL_MEDIA, text: '', offset: 0 }
				});
				await app.inspect.call('rpc', {
					command: 'library_add_to',
					args: {
						fromFolderId: ALL_MEDIA,
						entryIds: items.map((item) => item.entryId),
						toFolderId: folderId,
						line: null
					}
				});
				await clickText(`${FOLDERS} button`, 'Show');
				await waitUntil('the folder Show to open', async () =>
					(await texts(`${FOLDERS} [aria-current="true"]`)).includes('Show')
				);
				await waitUntil('the song in Show', async () => (await texts(SONGS)).length === 1);
			},
			{ timeout: 180_000 }
		);

		after(async () => {
			await app?.stop();
		});

		it('turns the chevron of a folder down while it is unfolded, with nothing in its row moving', async () => {
			const folded = await showRow();
			assert.equal(folded.icon, 'chevron-right');

			await toggleShow('true');
			const unfolded = await showRow();
			assert.equal(unfolded.icon, 'chevron-down');
			assert.deepEqual(unfolded.places, folded.places);

			await toggleShow('false');
			assert.deepEqual(await showRow(), folded);
		});

		it('shows the whole text of the buttons that ask to remove from a folder', async () => {
			await askFromSongMenu(language.removeFromFolder);

			assert.deepEqual(await dialogButtons(), [language.cancel, language.removeFromFolder]);
			assert.deepEqual(await cutButtons(), []);
		});

		it('shows the whole text of the buttons that ask to remove from the library', async () => {
			await askFromSongMenu(language.removeFromLibrary);

			assert.deepEqual(await dialogButtons(), [language.cancel, language.removeFromLibrary]);
			assert.deepEqual(await cutButtons(), []);
		});
	});
}
