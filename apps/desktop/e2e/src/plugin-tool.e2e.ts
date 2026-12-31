import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, readFile, rm, symlink } from 'node:fs/promises';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { promisify } from 'node:util';
import { repoRoot, startApp, targetDir, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const TOOL = path.join(
	targetDir,
	'debug',
	`streamline-plugin${process.platform === 'win32' ? '.exe' : ''}`
);
/**
 * In the repository, for its version of Rust, and as deep in there as the template is: the programs in
 * `node_modules/.bin` go up from where they are to find their package.
 */
const FOLDERS = path.join(repoRoot, 'target');
const PLUGIN = 'com.example.jingles';
const PAGE_PLUGIN = 'com.example.board';
const BUTTON = 'main button';

/** What an author does first, from `streamline-plugin new` to the window in the app. */
describe('a new plugin', () => {
	let folder: string;
	let app: RunningApp;

	const tool = async (workingFolder: string, ...args: string[]) => {
		const { stdout } = await promisify(execFile)(TOOL, args, {
			cwd: workingFolder,
			env: {
				...process.env,
				CARGO_TARGET_DIR: path.join(targetDir, 'plugin-tool'),
				// The packages are there already, see below.
				pnpm_config_verify_deps_before_run: 'false'
			}
		});
		return stdout;
	};
	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const inWindow = async <T>(windowId: string, action: () => Promise<T>) => {
		await app.ui.switchToFrame(`[data-window-id="${windowId}"] iframe`);
		try {
			return await action();
		} finally {
			await app.ui.switchToFrame(null);
		}
	};

	/** With the packages of its template, which are here already. */
	const pack = async (project: string, template: string, pluginId: string) => {
		await symlink(
			path.join(repoRoot, `sdk/cli/${template}/ui/node_modules`),
			path.join(project, 'ui/node_modules'),
			'junction'
		);
		await tool(project, 'pack');
		const packageFile = path.join(project, `dist/${pluginId}-0.1.0.slplugin`);
		assert.ok((await tool(project, 'validate', packageFile)).includes(`is fine: ${pluginId}`));
		return packageFile;
	};

	before(
		async () => {
			await mkdir(FOLDERS, { recursive: true });
			folder = await mkdtemp(path.join(FOLDERS, 'e2e-plugin-'));
			await tool(folder, 'new', PLUGIN);
			await tool(folder, 'new', PAGE_PLUGIN, '--page-only');
			const project = path.join(folder, 'jingles');
			// The versions of this repository, so a new version of someone else's package can't break
			// this test. The template has the same packages.
			await copyFile(path.join(repoRoot, 'Cargo.lock'), path.join(project, 'Cargo.lock'));
			const packageFile = await pack(project, 'template', PLUGIN);
			const pageFile = await pack(path.join(folder, 'board'), 'template-page', PAGE_PLUGIN);

			app = await startApp({ environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' } });
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).length > 0,
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('load_module', { path: packageFile });
			await app.inspect.call('load_module', { path: pageFile });
			const instances = ['jingles-1', 'jingles-2', 'board-1'].map((id, index) => ({
				id,
				moduleId: id === 'board-1' ? PAGE_PLUGIN : PLUGIN,
				title: '',
				x: 16 + index * 376,
				y: 16,
				width: 360,
				height: 240,
				zIndex: index + 1,
				minimized: false,
				settingsJson: '{}'
			}));
			await app.inspect.call('rpc', {
				command: 'layout_save',
				args: {
					layout: {
						id: 'e2e',
						name: 'E2E',
						isActive: true,
						createdAt: 0,
						updatedAt: 0,
						instances
					}
				}
			});
			await app.ui.reload();
			await waitUntil(
				'the frames',
				() => run<boolean>(`return document.querySelectorAll('iframe').length === 3;`),
				COMPILE_TIMEOUT_MS
			);
		},
		{ timeout: 240_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(folder, { recursive: true, force: true, maxRetries: 5 });
	});

	// This folder is one that git ignores. There Tailwind also reads `node_modules`, unless it is told
	// where to look.
	it('has nothing in its window that depends on the folder that it was made in', async () => {
		const script = await readFile(path.join(folder, 'jingles/ui/dist/index.js'), 'utf8');
		assert.match(script, /tailwindcss/);
		assert.doesNotMatch(script, /js\/components\/src/, 'the way to the toolkit is in it');
		assert.doesNotMatch(script, /bg-fixed/, 'there is a class in it that nothing uses');
	});

	it('counts in the window where the user clicks, and in no other', async () => {
		await inWindow('jingles-1', async () => {
			await waitUntil('the window', async () => (await app.ui.text('main p')) === 'Counted to 0');
			assert.equal(await app.ui.text(BUTTON), 'Count one more');
			await app.ui.click(BUTTON);
			await app.ui.click(BUTTON);
			await waitUntil('the count', async () => (await app.ui.text('main p')) === 'Counted to 2');
		});
		await inWindow('jingles-2', async () => {
			assert.equal(await app.ui.text('main p'), 'Counted to 0');
		});
	});

	it('also counts when it is only a page, without logic', async () => {
		await inWindow('board-1', async () => {
			await waitUntil('the window', async () => (await app.ui.text('main p')) === 'Counted to 0');
			await app.ui.click(BUTTON);
			await waitUntil('the count', async () => (await app.ui.text('main p')) === 'Counted to 1');
		});
	});
});
