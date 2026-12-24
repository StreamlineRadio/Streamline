import assert from 'node:assert/strict';
import { mkdtemp, readdir, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { launchAgain, startApp, type RunningApp } from './app.ts';
import { waitUntil } from './wait.ts';
import { appProcessIds } from './webprocess.ts';

const LINK = 'streamline://add-repo?url=https://example.com/index.json';

interface LaunchRequest {
	files: string[];
	links: string[];
}

const logOf = async (app: RunningApp): Promise<string> => {
	const logsDir = path.join(app.dataDir, 'logs');
	const files = await readdir(logsDir);
	return (await Promise.all(files.map((file) => readFile(path.join(logsDir, file), 'utf8')))).join(
		''
	);
};

const launchRequestsOf = (app: RunningApp) => app.inspect.call<LaunchRequest[]>('launch_requests');

/** The folder a second launch runs in, with a file in it. */
const makeLaunchFolder = async (): Promise<string> => {
	const folder = await realpath(await mkdtemp(path.join(tmpdir(), 'streamline-e2e-launch-')));
	await writeFile(path.join(folder, 'set.slplugin'), 'not a real package');
	return folder;
};

describe('a second launch of the app on the same data folder', () => {
	let app: RunningApp;
	let launchFolder: string;

	before(
		async () => {
			app = await startApp();
			launchFolder = await makeLaunchFolder();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (launchFolder) await rm(launchFolder, { recursive: true, force: true });
	});

	it('exits at once and hands its file and link to the running app, and drops the rest', async () => {
		const launch = await launchAgain(
			app.dataDir,
			['set.slplugin', LINK, '--password=hackme', 'missing.slplugin'],
			launchFolder
		);

		assert.equal(launch.exitCode, 0, launch.output);
		const requests = await waitUntil('the hand-over', async () => {
			const found = await launchRequestsOf(app);
			return found.length > 0 && found;
		});
		assert.deepEqual(requests, [
			{ files: [path.join(launchFolder, 'set.slplugin')], links: [LINK] }
		]);
	});

	it('leaves the running app answering', async () => {
		const version = await app.inspect.call<string>('rpc', { command: 'app_version' });

		assert.match(version, /^\d+\.\d+\.\d+/);
		await waitUntil('the version in the status bar', async () =>
			(await app.ui.text('body')).includes(`v${version}`)
		);
	});

	it('hands over a launch with no arguments, which only brings the window to the front', async () => {
		const before = (await launchRequestsOf(app)).length;

		const launch = await launchAgain(app.dataDir, [], launchFolder);

		assert.equal(launch.exitCode, 0, launch.output);
		assert.equal((await launchRequestsOf(app)).length, before);
	});

	it('is counted in the log, and nothing it was given is', async () => {
		const logged = await waitUntil('the hand-over in the log', async () => {
			const text = await logOf(app);
			return text.includes('a second launch handed over its arguments') && text;
		});

		assert.ok(!logged.includes('hackme'), 'a dropped argument is in the log');
		assert.ok(!logged.includes('add-repo'), 'a link is in the log');
		assert.ok(!logged.includes('set.slplugin'), 'a file is in the log');
	});
});

describe('apps with a data folder each', () => {
	let first: RunningApp;
	let second: RunningApp;
	let launchFolder: string;

	before(
		async () => {
			launchFolder = await makeLaunchFolder();
			first = await startApp();
			second = await startApp();
		},
		{ timeout: 240_000 }
	);

	after(async () => {
		await first?.stop();
		await second?.stop();
		if (launchFolder) await rm(launchFolder, { recursive: true, force: true });
	});

	it('run side by side, and a second launch only reaches the app of its own data folder', async () => {
		assert.notEqual(first.dataDir, second.dataDir);

		const launch = await launchAgain(second.dataDir, [LINK], launchFolder);

		assert.equal(launch.exitCode, 0, launch.output);
		await waitUntil('the hand-over', async () => (await launchRequestsOf(second)).length === 1);
		assert.deepEqual(await launchRequestsOf(first), []);
		assert.deepEqual(await launchRequestsOf(second), [{ files: [], links: [LINK] }]);
	});
});

describe('an app that does not answer', { skip: process.platform !== 'linux' }, () => {
	let app: RunningApp;
	let launchFolder: string;
	let appProcessId: number;

	before(
		async () => {
			app = await startApp();
			launchFolder = await makeLaunchFolder();
			const ids = await appProcessIds(app.dataDir);
			assert.equal(ids.length, 1);
			appProcessId = ids[0]!;
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (launchFolder) await rm(launchFolder, { recursive: true, force: true });
	});

	it('is left alone by a launch in the background, and goes on when it can', async () => {
		process.kill(appProcessId, 'SIGSTOP');
		const launch = await launchAgain(app.dataDir, [], launchFolder).finally(() =>
			process.kill(appProcessId, 'SIGCONT')
		);

		assert.equal(launch.exitCode, 1, launch.output);
		assert.deepEqual(await appProcessIds(app.dataDir), [appProcessId]);
		assert.match(
			await app.inspect.call<string>('rpc', { command: 'app_version' }),
			/^\d+\.\d+\.\d+/
		);
	});

	it('goes through its shutdown when it is asked to stop', async () => {
		process.kill(appProcessId, 'SIGTERM');

		await waitUntil(
			'the end of the app',
			async () => (await appProcessIds(app.dataDir)).length === 0,
			30_000
		);
		const logged = await logOf(app);
		assert.match(logged, /asked to stop, quitting/);
		assert.match(logged, /shutdown stage done stage=Db/);
	});
});
