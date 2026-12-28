import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { ignoreFocusLossOfTheSystem } from './focus-loss.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const REPOSITORY = 'https://github.com/StreamlineRadio/Streamline';

const BUTTON = '[data-testid="menu-help"]';
const MENU = '[role="menu"]';

// On Linux the app hands every page and folder it opens to the first launcher that works. Stand-ins
// first on the PATH write down what they are asked to open, or fail while the `fail` file exists,
// so the test starts no browser and no file manager.
const OPENER_ON_LINUX_ONLY = { skip: process.platform !== 'linux' };
const LAUNCHERS = ['xdg-open', 'gio', 'gnome-open', 'kde-open6', 'kde-open5', 'kde-open'];

describe('the Help menu of the real app', () => {
	let app: RunningApp;
	let openerDir: string;
	let openedFile: string;
	let failFile: string;
	let environmentFile: string;

	const opened = async (): Promise<string[]> => {
		const written = await readFile(openedFile, 'utf8').catch((err: NodeJS.ErrnoException) => {
			if (err.code === 'ENOENT') return '';
			throw err;
		});
		return written.split('\n').filter(Boolean);
	};

	const menuIsOpen = () =>
		app.ui.executeScript<boolean>(`return document.querySelector('${MENU}') !== null`);

	const openMenu = async () => {
		await app.ui.click(BUTTON);
		await waitUntil('the menu', menuIsOpen);
	};

	/** Where the parts of the bar and the windows are, so that two moments can be compared. */
	const barPlaces = () =>
		app.ui.executeScript<number[][]>(`
			return ['[role="menubar"]', '[data-testid="menu-settings"]', '[data-testid="menu-view"]', '${BUTTON}', 'main'].map((selector) => {
				const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
				return [x, y, width, height];
			});
		`);

	before(
		async () => {
			delete process.env.WEBKIT_DISABLE_DMABUF_RENDERER;
			delete process.env.JSC_watchdog;
			openerDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-opener-'));
			openedFile = path.join(openerDir, 'opened.txt');
			failFile = path.join(openerDir, 'fail');
			environmentFile = path.join(openerDir, 'environment.txt');
			const launcher = `#!/bin/sh\n[ -e '${failFile}' ] && exit 1\nprintf '%s\\n' "$1" >> '${openedFile}'\n/usr/bin/env > '${environmentFile}'\n`;
			for (const name of LAUNCHERS) {
				await writeFile(path.join(openerDir, name), launcher, { mode: 0o755 });
			}
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					PATH: `${openerDir}${path.delimiter}${process.env.PATH ?? ''}`
				}
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await ignoreFocusLossOfTheSystem(app);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (openerDir) await rm(openerDir, { recursive: true, force: true });
	});

	it('shows only the Help title until the user opens it', async () => {
		assert.equal(await app.ui.text(BUTTON), 'Help');
		assert.equal(await menuIsOpen(), false);
	});

	it('shows the version that the app answers to an rpc call', async () => {
		const version = await app.inspect.call<string>('rpc', { command: 'app_version' });

		await openMenu();

		assert.equal(await app.ui.text('[data-testid="menu-help-version"]'), `Version ${version}`);
		await app.ui.click(BUTTON);
		await waitUntil('the menu to close', async () => !(await menuIsOpen()));
	});

	it('leaves everything around it in place while it opens and closes', async () => {
		const placesBefore = await barPlaces();

		await openMenu();
		const placesWhileOpen = await barPlaces();
		await app.ui.click(BUTTON);
		await waitUntil('the menu to close', async () => !(await menuIsOpen()));
		const placesAfter = await barPlaces();

		assert.deepEqual(placesWhileOpen, placesBefore);
		assert.deepEqual(placesAfter, placesBefore);
	});

	it(
		'hands each page and the logs folder to the system, once each',
		OPENER_ON_LINUX_ONLY,
		async () => {
			const expected: Array<[item: string, target: string]> = [
				['documentation', `${REPOSITORY}#readme`],
				['report-issue', `${REPOSITORY}/issues/new`],
				['check-updates', `${REPOSITORY}/releases/latest`],
				['logs', path.join(app.dataDir, 'logs')]
			];

			for (const [item, target] of expected) {
				await openMenu();
				await app.ui.click(`[data-testid="menu-help-${item}"]`);
				await waitUntil(`the system to be asked to open ${target}`, async () =>
					(await opened()).includes(target)
				);
				await waitUntil('the menu to close', async () => !(await menuIsOpen()));
			}

			assert.deepEqual(
				await opened(),
				expected.map(([, target]) => target)
			);
		}
	);

	it(
		'leaves the variable it set for its own web view out of what it opens',
		OPENER_ON_LINUX_ONLY,
		async () => {
			const openedBefore = (await opened()).length;
			await rm(environmentFile, { force: true });
			await openMenu();
			await app.ui.click('[data-testid="menu-help-documentation"]');
			await waitUntil('the system to be asked to open the page', async () => {
				return (await opened()).length > openedBefore;
			});

			const environment = await waitUntil('the launcher to write its environment', async () => {
				const written = await readFile(environmentFile, 'utf8').catch(() => '');
				return written.includes('PATH=') && written.split('\n');
			});
			const own = [
				'WEBKIT_DISABLE_DMABUF_RENDERER',
				'STREAMLINE_DMABUF_OFF',
				'JSC_watchdog',
				'STREAMLINE_SCRIPT_LIMIT'
			];
			assert.ok(
				!environment.some((line) => own.includes(line.split('=')[0])),
				environment.join('\n')
			);
		}
	);

	it(
		'warns in a message, and leaves everything in place, when a page or the folder will not open',
		OPENER_ON_LINUX_ONLY,
		async () => {
			const alertText = () =>
				app.ui.executeScript<string>(
					`return document.querySelector('[role="alert"]')?.textContent ?? ''`
				);
			const placesBefore = await barPlaces();
			const openedBefore = await opened();
			await writeFile(failFile, '');

			try {
				await openMenu();
				await app.ui.click('[data-testid="menu-help-documentation"]');
				await waitUntil('the warning about the link', async () =>
					(await alertText()).includes("Couldn't open the link in your browser.")
				);
				assert.deepEqual(await barPlaces(), placesBefore);

				await openMenu();
				await app.ui.click('[data-testid="menu-help-logs"]');
				await waitUntil('the warning about the folder', async () =>
					(await alertText()).includes("Couldn't open the logs folder in your file manager.")
				);
				assert.deepEqual(await barPlaces(), placesBefore);
			} finally {
				await rm(failFile, { force: true });
			}

			assert.deepEqual(await opened(), openedBefore);
		}
	);

	it(
		'warns in a message, and asks no launcher, when the logs folder is not there',
		OPENER_ON_LINUX_ONLY,
		async () => {
			const openedBefore = await opened();
			await rm(path.join(app.dataDir, 'logs'), { recursive: true, force: true });

			await openMenu();
			await app.ui.click('[data-testid="menu-help-logs"]');

			await waitUntil('the warning about the folder', async () =>
				(
					await app.ui.executeScript<string>(
						`return document.querySelector('[role="alert"]')?.textContent ?? ''`
					)
				).includes("Couldn't open the logs folder in your file manager.")
			);
			assert.deepEqual(await opened(), openedBefore);
		}
	);
});
