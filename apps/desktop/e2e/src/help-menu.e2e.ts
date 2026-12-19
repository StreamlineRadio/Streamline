import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const REPOSITORY = 'https://github.com/StreamlineRadio/Streamline';

const BUTTON = '[data-testid="help-menu-button"]';
const MENU = '[role="menu"]';

// On Linux the app hands every page and folder it opens to `xdg-open`. A stand-in first on the
// PATH writes down what it is asked to open, so the test starts no browser and no file manager.
const OPENER_ON_LINUX_ONLY = { skip: process.platform !== 'linux' };

describe('the Help menu of the real app', () => {
	let app: RunningApp;
	let openerDir: string;
	let openedFile: string;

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

	/** Where the parts of the header are, so that two moments can be compared. */
	const headerPlaces = () =>
		app.ui.executeScript<number[][]>(`
			return ['h1', 'header label', '${BUTTON}', 'main'].map((selector) => {
				const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
				return [x, y, width, height];
			});
		`);

	before(
		async () => {
			openerDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-opener-'));
			openedFile = path.join(openerDir, 'opened.txt');
			await writeFile(
				path.join(openerDir, 'xdg-open'),
				`#!/bin/sh\nprintf '%s\\n' "$1" >> '${openedFile}'\n`,
				{ mode: 0o755 }
			);
			app = await startApp({
				environment: {
					STREAMLINE_AUDIO_BACKEND: 'null',
					PATH: `${openerDir}${path.delimiter}${process.env.PATH ?? ''}`
				}
			});
			await waitUntil(
				'the heading',
				async () => (await app.ui.text('h1')) === 'Streamline',
				SHELL_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (openerDir) await rm(openerDir, { recursive: true, force: true });
	});

	it('shows only the Help button until the user opens it', async () => {
		assert.equal(await app.ui.text(BUTTON), 'Help');
		assert.equal(await menuIsOpen(), false);
	});

	it('shows the version that the app answers to an rpc call', async () => {
		const version = await app.inspect.call<string>('rpc', { command: 'app_version' });

		await openMenu();

		assert.equal(await app.ui.text('[data-testid="help-version"]'), `Version ${version}`);
		await app.ui.click(BUTTON);
		await waitUntil('the menu to close', async () => !(await menuIsOpen()));
	});

	it('leaves everything around it in place while it opens and closes', async () => {
		const placesBefore = await headerPlaces();

		await openMenu();
		const placesWhileOpen = await headerPlaces();
		await app.ui.click(BUTTON);
		await waitUntil('the menu to close', async () => !(await menuIsOpen()));
		const placesAfter = await headerPlaces();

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
				await app.ui.click(`[data-testid="help-${item}"]`);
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
});
