import assert from 'node:assert/strict';
import { copyFile, mkdir, readdir, readFile, rename, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { appImageToCheck, CleanUser } from './appimage.ts';
import { packModule } from './module-package.ts';
import { waitUntil } from './wait.ts';

const PLUGIN_TYPE = 'application/x-streamline-plugin';
const PLUGIN_ICON = 'application-x-streamline-plugin';
const ICON_SIZES = [16, 22, 24, 32, 48, 64, 96, 128, 256, 512];
const ENTRY = 'com.streamlineradio.Streamline.desktop';
const TOOK_A_FILE = /took the arguments of a launch files=1/;
/** The Install button does nothing until the user can have read the question. */
const QUESTION_READ_MS = 3_000;

/** Runs in `linux-bundle.yml`, on a system without the libraries that the AppImage brings. */
describe('the AppImage on a clean desktop', { timeout: 600_000 }, () => {
	let user: CleanUser;
	let appImage: string;

	const plugin = async (name: string): Promise<string> => {
		const file = path.join(user.home, 'Mijn plugins', `${name}.slplugin`);
		await mkdir(path.dirname(file), { recursive: true });
		const moduleId = `com.example.${name.replaceAll(/[^a-z]/g, '')}`;
		await writeFile(file, packModule(moduleId, { 'index.js': 'export const mount = () => {};' }));
		return file;
	};
	const installed = async () => {
		const names = await readdir(user.plugins).catch(() => []);
		return names.filter((name) => name.endsWith('.slplugin')).sort();
	};
	/** The focus is on Cancel, and Install comes after it. */
	const pressInstall = async () => {
		await sleep(QUESTION_READ_MS);
		await user.run('xdotool', ['key', '--delay', '200', 'Tab', 'Return']);
	};
	const defaultApp = () => user.run('xdg-mime', ['query', 'default', PLUGIN_TYPE]);

	before(async () => {
		user = await CleanUser.create();
		appImage = path.join(user.home, 'Mijn apps', '100% één $HOME', 'Streamline.AppImage');
		await mkdir(path.dirname(appImage), { recursive: true });
		await copyFile(appImageToCheck(), appImage);
	});

	after(async () => {
		await user.screenshot('desktop-last');
		console.log(await user.log());
		await user.remove();
	});

	it('runs on a system that has no WebKitGTK and no PipeWire', async () => {
		const libraries = await user.run('/sbin/ldconfig', ['--print-cache']);
		assert.doesNotMatch(libraries, /libwebkit2gtk|libpipewire/);
	});

	it('has the licenses of everything in it', async () => {
		await user.run(appImage, ['--appimage-extract', 'usr/share/*']);
		const share = path.join(user.home, 'squashfs-root/usr/share');
		const doc = path.join(share, 'doc');
		// The copyright files of the packages leave the text of these to a folder of the system.
		for (const name of ['Apache-2.0', 'GPL-2', 'GPL-3', 'LGPL-2', 'LGPL-2.1', 'MPL-2.0']) {
			await stat(path.join(share, 'common-licenses', name));
		}
		const notices = (name: string) => readFile(path.join(doc, 'streamline', name), 'utf8');
		assert.match(await notices('bundled-packages.txt'), /^libwebkit2gtk-4\.1-0 /m);
		assert.match(await notices('rust-crates.txt'), /^tauri \d/m);
		assert.match(await notices('npm-packages.md'), /^## svelte - /m);
		assert.match(await notices('tool-notices.txt'), /^type2-runtime$/m);
	});

	it('shows its window, and makes itself the program for plugin files', async () => {
		user.start(appImage);

		await user.window();
		await user.logSays(/plugin files open in this AppImage from now on/);

		await sleep(2_000);
		await user.screenshot('desktop-first-start');
		const file = await plugin('een');
		assert.equal(await user.run('xdg-mime', ['query', 'filetype', file]), PLUGIN_TYPE);
		const icon = await user.run('gio', ['info', '--attributes=standard::icon', file]);
		assert.match(icon, new RegExp(`standard::icon: ${PLUGIN_ICON},`));
		assert.doesNotMatch(icon, /application-x-generic/);
		for (const size of ICON_SIZES) {
			const folder = path.join(user.dataHome, `icons/hicolor/${size}x${size}/mimetypes`);
			await stat(path.join(folder, `${PLUGIN_ICON}.png`));
		}
		assert.equal(await defaultApp(), ENTRY);
		await user.run('desktop-file-validate', [user.entry]);
	});

	it('writes nothing at the next start', async () => {
		await user.quit();
		const before = await stat(user.entry);
		user.start(appImage);
		await user.window();
		await sleep(2_000);

		assert.equal((await stat(user.entry)).mtimeMs, before.mtimeMs);
		await user.quit();
	});

	it('starts with the file that the user opens, and installs it', async () => {
		await user.open('gio', await plugin('één plugin (kopie)'));

		await user.window();
		await user.logSays(TOOK_A_FILE);
		await pressInstall();
		await user.screenshot('desktop-installing');

		await user.logSays(/installed a plugin/);
		assert.equal((await installed()).length, 1);
		await user.screenshot('desktop-installed');
		await user.run('xdotool', ['key', 'Escape']);
	});

	it('gets a file that the user opens while it runs, also as a URL', async () => {
		const file = await plugin('tweede 100% één');

		await user.open('gio', pathToFileURL(file).href);

		await user.logSays(TOOK_A_FILE, 2);
		await pressInstall();
		await user.logSays(/installed a plugin/, 2);
		await user.run('xdotool', ['key', 'Escape']);
		await user.quit();
	});

	it('is the program for plugin files again after it moved', async () => {
		const moved = path.join(user.home, 'Streamline.AppImage');
		await rename(appImage, moved);
		appImage = moved;
		user.start(appImage);
		await user.window();
		await user.logSays(/plugin files open in this AppImage from now on/, 2);

		assert.match(await readFile(user.entry, 'utf8'), new RegExp(`^TryExec=${moved}$`, 'm'));
		await user.open('xdg-open', await plugin('derde'));
		await user.logSays(TOOK_A_FILE, 3);
		await sleep(1_000);
		await user.screenshot('desktop-moved');
		await user.quit();
	});

	it('opens plugin files without FUSE too, when the user started it that way', async () => {
		const normalEntry = await readFile(user.entry, 'utf8');
		const temporary = path.join(user.home, 'tmp');
		await mkdir(temporary);
		user.environment.TMPDIR = temporary;
		user.start(appImage, ['--appimage-extract-and-run']);
		await user.window();
		await user.logSays(/plugin files open in this AppImage from now on/, 3);

		assert.match(await readFile(user.entry, 'utf8'), /^Exec=.* --appimage-extract-and-run /m);
		await user.quit();

		await user.open('gio', await plugin('vierde'));
		await user.window();
		await user.logSays(TOOK_A_FILE, 4);
		assert.equal((await stat(user.unpackFolder)).mode & 0o777, 0o700);
		assert.equal(user.variable('APPDIR')?.startsWith(`${user.unpackFolder}/`), true);
		assert.equal(user.variable('TMPDIR'), temporary);

		// The second Streamline runs from the same files, and must not take them away at its end.
		await user.open('gio', await plugin('vijfde'));
		await user.logSays(TOOK_A_FILE, 5);
		await sleep(3_000);
		await stat(path.join(user.variable('APPDIR') ?? '', 'usr/bin/streamline'));

		await user.quit();
		delete user.environment.TMPDIR;
		user.start(appImage);
		await user.logSays(/plugin files open in this AppImage from now on/, 4);
		assert.equal(await readFile(user.entry, 'utf8'), normalEntry);
		await user.quit();
	});

	it('leaves another program that the user chose for plugin files', async () => {
		const applications = path.join(user.dataHome, 'applications');
		const other = 'other.desktop';
		await writeFile(
			path.join(applications, other),
			`[Desktop Entry]\nType=Application\nName=Other\nExec=/usr/bin/true %f\nMimeType=${PLUGIN_TYPE};\n`
		);
		await user.run('xdg-mime', ['default', other, PLUGIN_TYPE]);
		await waitUntil('the choice of the user', async () => (await defaultApp()) === other);
		const again = path.join(user.home, 'Again.AppImage');
		await rename(appImage, again);
		appImage = again;

		user.start(appImage);
		await user.logSays(/plugin files open in this AppImage from now on/, 5);

		assert.equal(await defaultApp(), other);
	});
});
