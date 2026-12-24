import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp, type RunningApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { dialogsArePlaced } from './dialogs.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { KEYS } from './webdriver.ts';

const SHELL_TIMEOUT_MS = 30_000;
/** The app writes the layout half a second after its last change, and the test closes the app. */
const LAYOUT_SAVED_MS = 1_500;
const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };

const DIALOG = '[role="dialog"]';
const LIBRARY_DEFAULTS = '{"compact":true}';
const ENCODERS_DEFAULTS = '{"showMeters":false}';

const libraryWindow = (id: string, x: number, settingsJson: string) => ({
	id,
	moduleId: 'streamline.library',
	title: id,
	x,
	y: 20,
	width: 500,
	height: 420,
	zIndex: 1,
	minimized: false,
	settingsJson
});

type Rect = { x: number; y: number; width: number; height: number };

/** Every part of the dialog by its path in it, and where it is. */
const MEASURE_DIALOG = `
	const found = {};
	const walk = (element, path) => {
		const { x, y, width, height } = element.getBoundingClientRect();
		found[element.tagName.toLowerCase() + ' ' + path.join('.')] = { x, y, width, height };
		[...element.children].forEach((child, index) => walk(child, [...path, index]));
	};
	walk(document.querySelector(arguments[0]), []);
	return found;
`;

describe('the defaults of the module windows and the values of their own, in the real app', () => {
	let dataDir: string;
	let app: RunningApp | undefined;

	const rpc = <T>(command: string, args: object = {}) =>
		app!.inspect.call<T>('rpc', { command, args });

	const defaults = () => rpc<Record<string, string>>('window_defaults');

	const settingsOfWindows = async () => {
		const layout = await rpc<unknown>('layout_active');
		assert.ok(isRecord(layout) && Array.isArray(layout.instances));
		return Object.fromEntries(
			layout.instances
				.filter(isRecord)
				.map(({ id, settingsJson }) => [String(id), String(settingsJson)])
		);
	};

	const start = async (environment: Record<string, string> = ENVIRONMENT) => {
		app = await startApp({ environment, dataDir });
		await ignoreFocusLossOfTheSystem(app);
	};

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			await start();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('has no defaults on a new profile', async () => {
		assert.deepEqual(await defaults(), {});
	});

	it('keeps the default of each module and the own value of a window after a restart', async () => {
		await rpc('layout_save', {
			layout: {
				id: 'e2e',
				name: 'E2E',
				isActive: true,
				createdAt: 0,
				updatedAt: 0,
				instances: [libraryWindow('library-a', 20, '{}'), libraryWindow('library-b', 540, '{}')]
			}
		});
		await rpc('window_defaults_merge', {
			moduleId: 'streamline.library',
			changesJson: LIBRARY_DEFAULTS
		});
		await rpc('window_defaults_merge', {
			moduleId: 'streamline.encoders',
			changesJson: ENCODERS_DEFAULTS
		});
		await rpc('layout_update_instance', {
			instanceId: 'library-a',
			patch: { settingsJson: '{"compact":false}' }
		});
		assert.deepEqual(await defaults(), {
			'streamline.library': LIBRARY_DEFAULTS,
			'streamline.encoders': ENCODERS_DEFAULTS
		});

		await sleep(LAYOUT_SAVED_MS);
		await app!.stop({ keepData: true });
		await start();

		assert.deepEqual(await defaults(), {
			'streamline.library': LIBRARY_DEFAULTS,
			'streamline.encoders': ENCODERS_DEFAULTS
		});
		assert.deepEqual(await settingsOfWindows(), {
			'library-a': '{"compact":false}',
			'library-b': '{}'
		});
	});

	it('changes only the keys a save names, and touches no other module', async () => {
		await rpc('window_defaults_merge', {
			moduleId: 'streamline.library',
			changesJson: '{"tips":false}'
		});
		await rpc('window_defaults_merge', {
			moduleId: 'streamline.library',
			changesJson: '{"compact":false}'
		});

		const found = await defaults();
		assert.deepEqual(Object.keys(found).sort(), ['streamline.encoders', 'streamline.library']);
		assert.deepEqual(JSON.parse(found['streamline.library']), { compact: false, tips: false });
		assert.equal(found['streamline.encoders'], ENCODERS_DEFAULTS);
	});

	describe('the settings dialog of the Library, with settings that all its windows share and a setting of its own', () => {
		const LIBRARY_A = 'section[data-window-id="library-a"]';
		const LIBRARY_B = 'section[data-window-id="library-b"]';
		const ENGLISH = {
			settings: 'Settings',
			songs: 'Songs',
			compactView: 'Compact view',
			reset: 'Reset to default: Compact view',
			ownValue: 'This window has its own value'
		};
		const DUTCH = {
			settings: 'Instellingen',
			songs: 'Nummers',
			compactView: 'Compacte weergave',
			reset: 'Terug naar de standaard: Compacte weergave',
			ownValue: 'Dit venster heeft een eigen waarde'
		};
		/** The texts of the language the app runs in. */
		let words = ENGLISH;
		const reset = () => `${DIALOG} button[aria-label="${words.reset}"]`;
		const ownMark = () => `${DIALOG} [aria-label="${words.ownValue}"]`;
		const NORMAL_ROW = 44;
		const COMPACT_ROW = 24;
		const NORMAL_WINDOW = { width: 1280, height: 800 };
		const SMALL_WINDOW = { width: 320, height: 240 };

		const present = (selector: string) =>
			app!.ui.executeScript<boolean>(
				`return Boolean(document.querySelector(arguments[0]));`,
				selector
			);

		const measureDialog = () => app!.ui.executeScript<Record<string, Rect>>(MEASURE_DIALOG, DIALOG);

		const buttonNames = () =>
			app!.ui.executeScript<string[]>(
				`return [...document.querySelectorAll(arguments[0] + ' button')].map((button) => button.getAttribute('aria-label') ?? button.textContent.trim());`,
				DIALOG
			);

		const switchLabels = () =>
			app!.ui.executeScript<string[]>(
				`return [...document.querySelectorAll(arguments[0] + ' label')].map((label) => label.textContent.trim());`,
				DIALOG
			);

		const compactSwitch = () =>
			app!.ui.executeScript<boolean>(
				`return [...document.querySelectorAll(arguments[0] + ' label')]
					.find((label) => label.textContent.trim() === arguments[1]).querySelector('input').checked;`,
				DIALOG,
				words.compactView
			);

		/** Presses the switch of the setting, or the button, without scrolling to it, so nothing it shows moves for that. */
		const press = (selector: string, text?: string) =>
			app!.ui.executeScript<null>(
				`const found = [...document.querySelectorAll(arguments[0])]
					.find((element) => arguments[1] === null || element.textContent.trim() === arguments[1]);
				found.click();
				return null;`,
				selector,
				text ?? null
			);

		const pressCompactView = () => press(`${DIALOG} label`, words.compactView);

		const openDialog = async (windowSelector: string) => {
			await app!.ui.click(`${windowSelector} button[title="${words.settings}"]`);
			await waitUntil('the dialog', () => present(DIALOG));
			await dialogsArePlaced(app!.ui);
		};

		const closeDialog = async () => {
			await app!.ui.press(KEYS.escape);
			await waitUntil('the dialog to close', async () => !(await present(DIALOG)));
		};

		const rowHeightIn = (windowSelector: string) =>
			app!.ui.executeScript<number | null>(
				`const row = document.querySelector(arguments[0] + ' ul[aria-label="' + arguments[1] + '"] li');
				return row ? row.getBoundingClientRect().height : null;`,
				windowSelector,
				words.songs
			);

		const waitForRowHeight = (windowSelector: string, height: number) =>
			waitUntil(`rows of ${height}px in ${windowSelector}`, async () => {
				const found = await rowHeightIn(windowSelector);
				return found === height;
			});

		const libraryWindows = async () =>
			Object.fromEntries(
				Object.entries(await settingsOfWindows()).filter(([id]) => id.startsWith('library-'))
			);

		const waitForWindowSettings = (id: string, settingsJson: string) =>
			waitUntil(
				`the settings of ${id} to be ${settingsJson}`,
				async () => (await settingsOfWindows())[id] === settingsJson
			);

		const compactDefault = async () => {
			const { 'streamline.library': library } = await defaults();
			const { compactView } = JSON.parse(library ?? '{}') as { compactView?: boolean };
			return compactView;
		};

		const waitForCompactDefault = (compact: boolean) =>
			waitUntil(
				`the default of the compact view to be ${compact}`,
				async () => (await compactDefault()) === compact
			);

		/** The parts of the dialog that were there before are where they were. */
		const assertNothingMoved = (before: Record<string, Rect>, after: Record<string, Rect>) => {
			for (const [part, place] of Object.entries(before)) {
				assert.deepEqual(after[part], place, `${part} moved`);
			}
		};

		const resizeApp = async ({ width, height }: { width: number; height: number }) => {
			await app!.ui.resizeWindow(width, height);
			await waitUntil(
				`the window to be ${width} by ${height}`,
				async () =>
					await app!.ui.executeScript<boolean>(
						`return window.innerWidth === arguments[0] && window.innerHeight === arguments[1];`,
						width,
						height
					)
			);
			await dialogsArePlaced(app!.ui);
		};

		before(async () => {
			const songs = path.join(dataDir, 'songs');
			await mkdir(songs);
			for (const title of ['Song A', 'Song B', 'Song C']) {
				await writeFile(path.join(songs, `${title}.wav`), silentWav(0.05));
			}
			await rpc('layout_save', {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [libraryWindow('library-a', 20, '{}'), libraryWindow('library-b', 540, '{}')]
				}
			});
			await rpc('window_defaults_merge', {
				moduleId: 'streamline.library',
				changesJson: '{"compactView":false}'
			});
			await app!.inspect.call('drop_files', { paths: [songs] });
			await rpc('library_add', {
				request: {
					paths: [songs],
					folderId: 'all-media',
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					choices: []
				}
			});
			await app!.ui.reload();
			await ignoreFocusLossOfTheSystem(app!);
			await waitUntil(
				'the songs in both windows',
				async () =>
					(await rowHeightIn(LIBRARY_A)) !== null && (await rowHeightIn(LIBRARY_B)) !== null,
				SHELL_TIMEOUT_MS
			);
		});

		afterEach(async () => {
			if (await present(DIALOG)) await closeDialog();
		});

		it('offers the settings of all windows and the compact view, with no mark, no reset button, and the buttons for a default', async () => {
			await openDialog(LIBRARY_A);

			assert.deepEqual(await switchLabels(), [
				'Ask before removing from a folder',
				'Check all media when Streamline starts',
				words.compactView
			]);
			assert.deepEqual(await buttonNames(), [
				'Close',
				'Make this the default',
				'Use for all windows'
			]);
			assert.equal(await present(ownMark()), false);
			assert.equal(await compactSwitch(), false);
			assert.equal(await rowHeightIn(LIBRARY_A), NORMAL_ROW);
		});

		it('moves nothing when a switch is changed', async () => {
			await openDialog(LIBRARY_A);
			const before = await measureDialog();
			const [first] = await app!.ui.executeScript<boolean[]>(
				`return [...document.querySelectorAll(arguments[0] + ' [role="switch"]')].map((input) => input.checked);`,
				DIALOG
			);

			await app!.ui.click(`${DIALOG} label`);
			await waitUntil('the switch to change', async () => {
				const [now] = await app!.ui.executeScript<boolean[]>(
					`return [...document.querySelectorAll(arguments[0] + ' [role="switch"]')].map((input) => input.checked);`,
					DIALOG
				);
				return now !== first;
			});

			assert.deepEqual(await measureDialog(), before);
		});

		const WINDOW_SIZES = [
			['the window of the app has its usual size', NORMAL_WINDOW],
			['the window of the app has the smallest size', SMALL_WINDOW]
		] as const;

		const movesNothingWhenTheOwnValueComesAndGoes =
			(windowSize: typeof NORMAL_WINDOW) => async () => {
				await openDialog(LIBRARY_A);
				await resizeApp(windowSize);
				try {
					const before = await measureDialog();

					await pressCompactView();
					await waitUntil(
						'the mark and the reset button',
						async () => (await present(ownMark())) && (await present(reset()))
					);
					const own = await measureDialog();
					assert.ok(
						Object.keys(own).length > Object.keys(before).length,
						'the mark and the button show'
					);
					assertNothingMoved(before, own);

					await press(reset());
					await waitUntil(
						'the mark and the reset button to go',
						async () => !(await present(ownMark())) && !(await present(reset()))
					);
					assert.deepEqual(await measureDialog(), before);
					await waitForWindowSettings('library-a', '{}');
				} finally {
					await resizeApp(NORMAL_WINDOW);
				}
			};

		for (const [size, windowSize] of WINDOW_SIZES) {
			it(
				`moves nothing when the mark and the reset button of the own value come and go, and ${size}`,
				movesNothingWhenTheOwnValueComesAndGoes(windowSize)
			);
		}

		it('gives a window its own value, leaves it alone when a new default is made, and has it follow the default again after "Reset"', async () => {
			await openDialog(LIBRARY_A);
			await pressCompactView();
			await waitForRowHeight(LIBRARY_A, COMPACT_ROW);
			assert.equal(await rowHeightIn(LIBRARY_B), NORMAL_ROW);
			await waitForWindowSettings('library-a', '{"compactView":true}');
			await pressCompactView();
			await waitForRowHeight(LIBRARY_A, NORMAL_ROW);
			await waitForWindowSettings('library-a', '{"compactView":false}');
			assert.equal(
				await present(ownMark()),
				true,
				'a value of its own that is off is still its own'
			);
			await closeDialog();

			await openDialog(LIBRARY_B);
			await pressCompactView();
			await waitForRowHeight(LIBRARY_B, COMPACT_ROW);
			await press(`${DIALOG} button`, 'Make this the default');
			await waitForCompactDefault(true);
			await waitUntil('the mark of the window to go', async () => !(await present(ownMark())));
			assert.equal(await compactSwitch(), true, 'the window follows the default it made');
			await closeDialog();

			assert.deepEqual(await libraryWindows(), {
				'library-a': '{"compactView":false}',
				'library-b': '{}'
			});
			assert.equal(await rowHeightIn(LIBRARY_B), COMPACT_ROW, 'the window without a value follows');
			assert.equal(await rowHeightIn(LIBRARY_A), NORMAL_ROW, 'the window with a value keeps it');

			await openDialog(LIBRARY_A);
			assert.equal(await present(ownMark()), true);
			await press(reset());
			await waitForRowHeight(LIBRARY_A, COMPACT_ROW);
			assert.equal(await compactSwitch(), true);
			assert.equal(await present(ownMark()), false);
			await waitForWindowSettings('library-a', '{}');
			assert.equal(await compactDefault(), true);
			assert.equal((await defaults())['streamline.encoders'], ENCODERS_DEFAULTS);
		});

		it('sets every window to the value of this one with "Use for all windows"', async () => {
			await openDialog(LIBRARY_A);
			await pressCompactView();
			await waitForRowHeight(LIBRARY_A, NORMAL_ROW);
			await closeDialog();
			await openDialog(LIBRARY_B);
			await pressCompactView();
			await waitForRowHeight(LIBRARY_B, NORMAL_ROW);

			await press(`${DIALOG} button`, 'Use for all windows');

			await waitForCompactDefault(false);
			await waitForWindowSettings('library-a', '{}');
			await waitForWindowSettings('library-b', '{}');
			assert.equal(await rowHeightIn(LIBRARY_A), NORMAL_ROW);
			assert.equal(await rowHeightIn(LIBRARY_B), NORMAL_ROW);
		});

		it('keeps the own value of a window and the default of the Library after a restart, and the other window follows that default', async () => {
			await openDialog(LIBRARY_A);
			await pressCompactView();
			await waitForRowHeight(LIBRARY_A, COMPACT_ROW);
			await waitForWindowSettings('library-a', '{"compactView":true}');
			await closeDialog();

			await sleep(LAYOUT_SAVED_MS);
			await app!.stop({ keepData: true });
			await start();

			await waitUntil(
				'the songs in both windows',
				async () =>
					(await rowHeightIn(LIBRARY_A)) !== null && (await rowHeightIn(LIBRARY_B)) !== null,
				SHELL_TIMEOUT_MS
			);
			assert.equal(await rowHeightIn(LIBRARY_A), COMPACT_ROW);
			assert.equal(await rowHeightIn(LIBRARY_B), NORMAL_ROW);
			assert.deepEqual(await libraryWindows(), {
				'library-a': '{"compactView":true}',
				'library-b': '{}'
			});
			assert.equal(await compactDefault(), false);
		});

		describe('in Dutch, where the label of the setting is longer', () => {
			before(async () => {
				await rpc('layout_update_instance', {
					instanceId: 'library-a',
					patch: { settingsJson: '{}' }
				});
				await sleep(LAYOUT_SAVED_MS);
				await app!.stop({ keepData: true });
				await start({ ...ENVIRONMENT, LC_ALL: 'nl_NL.UTF-8', LANGUAGE: 'nl' });
				words = DUTCH;
				await waitUntil(
					'the songs in both windows',
					async () =>
						(await rowHeightIn(LIBRARY_A)) !== null && (await rowHeightIn(LIBRARY_B)) !== null,
					SHELL_TIMEOUT_MS
				);
			});

			after(() => {
				words = ENGLISH;
			});

			it('shows the setting in Dutch', async () => {
				await openDialog(LIBRARY_A);

				assert.ok((await switchLabels()).includes(DUTCH.compactView));
			});

			for (const [size, windowSize] of WINDOW_SIZES) {
				it(
					`moves nothing when the mark and the reset button of the own value come and go, and ${size}`,
					movesNothingWhenTheOwnValueComesAndGoes(windowSize)
				);
			}
		});
	});
});
