import assert from 'node:assert/strict';
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startApp } from './app.ts';
import { isRecord } from './dev-inspect.ts';
import { assertNothingWentWrong, readStats } from './health.ts';
import { moduleScript, packModule } from './module-package.ts';
import { silentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';
import { appProcessIds, killWebProcesses, webProcessIds } from './webprocess.ts';

const SHELL_TIMEOUT_MS = 30_000;
/**
 * How soon the app has to have stopped a module. It takes 4 to 5 seconds, and longer on a busy
 * computer, since what counts is what the page computed.
 */
const STOPPED_WITHIN_MS = 15_000;
/** When it takes WebKit to cut the script off, or the app to end the web process. */
const ENDED_WITHIN_MS = 25_000;
const BACK_WITHIN_MS = 3000;
/** For 5 seconds after its page opened, a module is the first that the app suspects. */
const OPENED_LATELY_MS = 8000;
const SONG_SECONDS = 300;
const DECK = 'streamline.deck';
const FLOODING = 'com.example.flooding';
const CALM = 'com.example.calm';
const LOOPING = 'com.example.looping';
const HUNG = 'This module stopped responding, so it was stopped.';
const FLOODED = 'This module asked for more than Streamline can handle, so it was stopped.';
const SUSPECTED = /^One of your modules made Streamline hang or used too much memory\./;
/** What the app may grow by during a flood. Its limit is 1 GB (page_watch.rs). */
const MOST_GROWTH_MB = 400;

const moduleWindow = (id: string, moduleId: string, x: number, y: number, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y,
	width: 420,
	height: 240,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

const scopeOf = (windowId: string) => `[data-window-id="${windowId}"]`;

/**
 * The app with a deck that plays, and modules that get in its way when a test says so. WebDriver
 * ends with the web process, so a test that has that end works without it.
 */
const openApp = async (environment: Record<string, string> = {}, { outlivesPage = false } = {}) => {
	const app = await startApp({
		environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en', ...environment }
	});
	/** The window whose page the test works in, when that works without WebDriver. */
	let pageLabel = 'main';
	const workIn = (label: string) => (pageLabel = label);
	const run = <T>(script: string, ...args: unknown[]) =>
		outlivesPage
			? app.inspect.call<T>('eval', {
					script: `(function () { ${script} }).apply(null, ${JSON.stringify(args)})`,
					label: pageLabel
				})
			: app.ui.executeScript<T>(script, ...args);

	/** What the store says of a window. It comes from the host, so also while the page hangs. */
	const stateOf = async (windowId: string) => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		const entry = entries.find(
			(candidate) =>
				isRecord(candidate) &&
				candidate.instance === windowId &&
				candidate.interface === 'streamline:module@1'
		);
		assert.ok(isRecord(entry) && isRecord(entry.state), `${windowId} has a state`);
		return entry.state as { status: string; stopReason: string | null; run: number | null };
	};

	const isPlaying = async () => {
		const entries = await app.inspect.call<unknown[]>('store_dump');
		return entries.some(
			(entry) =>
				isRecord(entry) &&
				entry.interface === 'streamline:deck@1' &&
				isRecord(entry.state) &&
				entry.state.isPlaying === true
		);
	};

	const stops = (windowId: string, stopReason: string, timeoutMs = STOPPED_WITHIN_MS) =>
		waitUntil(
			`${windowId} to be stopped`,
			async () => (await stateOf(windowId)).stopReason === stopReason,
			timeoutMs
		);

	const places = () =>
		run<Record<string, object>>(
			`return Object.fromEntries([...document.querySelectorAll('[data-window-id]')].map((section) => {
				const { x, y, width, height } = section.getBoundingClientRect();
				return [section.dataset.windowId, { x, y, width, height }];
			}));`
		);

	let lastOpenedAt = 0;
	/** Waits until no module opened lately, so that each can be the one that hangs. */
	const openedLongAgo = () =>
		sleep(Math.max(0, lastOpenedAt + OPENED_LATELY_MS - performance.now()));

	/** Waits until the module in this part of the page is loaded and does its work. */
	const isAlive = (scope: string) =>
		waitUntil(`${scope} to be alive`, async () => {
			await run(
				`if (window.beating) return null;
				window.beating = new Set();
				window.addEventListener('message', ({ source, data }) => {
					if (data.beat) window.beating.add(source);
				});
				return null;`
			);
			await run(`window.beating.clear(); return null;`);
			await sleep(200);
			return run<boolean>(
				`const frame = document.querySelector(arguments[0] + ' iframe:not(.invisible)');
				return frame !== null && window.beating.has(frame.contentWindow);`,
				scope
			);
		});

	/** WebDriver never answers what it is asked while a page hangs. */
	const loopEnds = async () => {
		await waitUntil(
			'the web processes to have nothing to do',
			async () => {
				const before = await computedBy(app.dataDir);
				await sleep(500);
				return (await computedBy(app.dataDir)) - before < 100;
			},
			ENDED_WITHIN_MS
		);
		// The app counts a page as back after an answer without the frame that hung.
		await sleep(BACK_WITHIN_MS);
	};

	/** What the window says in place of the module, once it has the button. */
	const messageIn = (scope: string) =>
		waitUntil(
			'the message',
			() =>
				run<string | null>(
					`const root = document.querySelector(arguments[0]);
					const button = [...root.querySelectorAll('button')].find(
						({ textContent }) => textContent.trim() === 'Load again'
					);
					if (!button || root.querySelector('iframe')) return null;
					return root.querySelector('[role="status"]').textContent.trim();`,
					scope
				),
			SHELL_TIMEOUT_MS
		);

	const loadAgain = async (scope: string) => {
		await run(
			`[...document.querySelector(arguments[0]).querySelectorAll('button')]
				.find(({ textContent }) => textContent.trim() === 'Load again')
				.click();
			return null;`,
			scope
		);
		await isAlive(scope);
		lastOpenedAt = performance.now();
	};

	const flood = (scope: string, kind: string) =>
		run(
			`document.querySelector(arguments[0] + ' iframe').contentWindow.postMessage(arguments[1], '*');
			return null;`,
			scope,
			kind
		);

	/** Sets a mark that is gone once the page is another one. */
	const markThePage = () => run(`window.isTheSame = true; return null;`);
	/** Null when the page lost the question. */
	const isTheSamePage = () => run<boolean | null>(`return window.isTheSame === true;`);

	/**
	 * What happens to the update that is on its way when WebKit cuts a script off, once in a while:
	 * the host never hears that it arrived, and sends no more.
	 */
	const loseAnUpdate = () =>
		run(
			`const send = window.fetch;
			window.fetch = (...request) => {
				if (!String(request[0]).endsWith('store_ack')) return send(...request);
				window.fetch = send;
				return new Promise(() => {});
			};
			return null;`
		);

	const install = async (moduleId: string, script: string) => {
		const packageFile = path.join(app.dataDir, `${moduleId}.slplugin`);
		await writeFile(packageFile, packModule(moduleId, { 'index.js': script }));
		await app.inspect.call('load_module', { path: packageFile });
	};

	const openTheLayout = async () => {
		await waitUntil(
			'the menu bar',
			async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
			SHELL_TIMEOUT_MS
		);
		await install(FLOODING, moduleScript('flooding'));
		await install(CALM, moduleScript('flooding'));
		await app.inspect.call('rpc', {
			command: 'layout_save',
			args: {
				layout: {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [
						moduleWindow('deck-1', DECK, 16, 16, 1),
						moduleWindow('flooding-1', FLOODING, 450, 16, 2),
						moduleWindow('calm-1', CALM, 16, 270, 3),
						moduleWindow('looping-1', LOOPING, 450, 270, 4)
					]
				}
			}
		});
		await app.ui.reload();
		await isAlive(scopeOf('flooding-1'));
		await isAlive(scopeOf('calm-1'));
		lastOpenedAt = performance.now();
	};

	const playTheDeck = async () => {
		const song = path.join(app.dataDir, 'song.wav');
		await writeFile(song, silentWav(SONG_SECONDS));
		const [x, y] = await run<[number, number]>(
			`const { x, y, width, height } = document
				.querySelector('[data-window-id="deck-1"] [data-testid="deck-duration"]')
				.getBoundingClientRect();
			return [x + width / 2, y + height / 2];`
		);
		await app.inspect.call('drop_files', { paths: [song], at: { x, y, shift: false } });
		const play = '[data-window-id="deck-1"] button[title="Play"]:enabled';
		await waitUntil('the Play button', () =>
			run<boolean>('return document.querySelector(arguments[0]) !== null', play)
		);
		await app.ui.click(play);
		await waitUntil('the deck to play', isPlaying);
	};

	/** The audio went on without a gap. */
	const assertThatTheDeckPlaysOn = async () => {
		assert.equal(await isPlaying(), true);
		assertNothingWentWrong((await readStats(app.inspect)).health);
	};

	try {
		await openTheLayout();
		await playTheDeck();
	} catch (err) {
		await app.stop();
		throw err;
	}
	return {
		app,
		run,
		stateOf,
		stops,
		places,
		isAlive,
		loopEnds,
		messageIn,
		loadAgain,
		flood,
		loseAnUpdate,
		markThePage,
		isTheSamePage,
		workIn,
		openedLongAgo,
		install,
		assertThatTheDeckPlaysOn
	};
};

/** How long the web processes of the app have computed, in milliseconds. */
const computedBy = async (dataDir: string): Promise<number> => {
	const times = (await webProcessIds(dataDir)).map(async (id) => {
		const stat = await readFile(`/proc/${id}/stat`, 'utf8');
		const [user, system] = stat.slice(stat.lastIndexOf(')')).split(' ').slice(12, 14);
		return (Number(user) + Number(system)) * 10;
	});
	return (await Promise.all(times)).reduce((sum, time) => sum + time, 0);
};

const memoryOf = async (processId: number): Promise<number> => {
	const status = await readFile(`/proc/${processId}/status`, 'utf8');
	return Number(/VmRSS:\s+(\d+) kB/.exec(status)![1]) / 1024;
};

/** The most memory a process has until `stop` is called, in MB. */
const watchMemory = (processId: number) => {
	let most = 0;
	const timer = setInterval(async () => {
		most = Math.max(most, await memoryOf(processId).catch(() => 0));
	}, 100);
	return {
		stop: () => {
			clearInterval(timer);
			return most;
		}
	};
};

const FLOODING_WINDOW = scopeOf('flooding-1');
const CALM_WINDOW = scopeOf('calm-1');

describe(
	'a module that floods or hangs the app',
	{ skip: process.platform !== 'linux' && 'WebKitGTK only' },
	() => {
		let rig: Awaited<ReturnType<typeof openApp>>;

		before(
			async () => {
				rig = await openApp();
			},
			{ timeout: 120_000 }
		);

		after(() => rig?.app.stop());

		it('stops one that keeps sending requests, and the app stays small', async () => {
			const [appId] = await appProcessIds(rig.app.dataDir);
			const places = await rig.places();
			const calmRun = (await rig.stateOf('calm-1')).run;
			await rig.markThePage();
			const before = await memoryOf(appId);
			const memory = watchMemory(appId);

			await rig.flood(FLOODING_WINDOW, 'requests');
			await rig.stops('flooding-1', 'flooded');

			assert.equal(await rig.messageIn(FLOODING_WINDOW), FLOODED);
			await sleep(2000);
			const growth = memory.stop() - before;
			assert.ok(growth < MOST_GROWTH_MB, `the app grew by ${growth} MB`);
			assert.equal(await rig.isTheSamePage(), true);
			assert.deepEqual(await rig.places(), places);
			await rig.isAlive(CALM_WINDOW);
			assert.equal((await rig.stateOf('calm-1')).run, calmRun);
			await rig.assertThatTheDeckPlaysOn();
			await rig.loadAgain(FLOODING_WINDOW);
		});

		it('gives a module no way to send messages to the app itself', async () => {
			// A frame has the handlers of the page around it.
			assert.equal(
				await rig.run(`return typeof window.webkit?.messageHandlers?.ipc;`),
				'undefined'
			);
		});

		it('stops the module that hangs from the start, and nothing else', async () => {
			const places = await rig.places();
			await rig.markThePage();
			const script = `const end = performance.now() + 25_000; while (performance.now() < end);`;

			await rig.openedLongAgo();
			await rig.install(LOOPING, script);
			await rig.stops('looping-1', 'hung');
			await rig.loopEnds();

			assert.equal(await rig.messageIn(scopeOf('looping-1')), HUNG);
			assert.equal(await rig.isTheSamePage(), true);
			assert.deepEqual(await rig.places(), places);
			await rig.isAlive(FLOODING_WINDOW);
			await rig.isAlive(CALM_WINDOW);
			await rig.assertThatTheDeckPlaysOn();
		});

		it('stops every module that can be the one that hangs, until it is loaded again', async () => {
			const places = await rig.places();
			await rig.markThePage();

			await rig.openedLongAgo();
			await rig.flood(FLOODING_WINDOW, 'a loop');
			await rig.stops('flooding-1', 'suspected');
			await rig.stops('calm-1', 'suspected');
			await rig.loopEnds();

			assert.match(await rig.messageIn(FLOODING_WINDOW), SUSPECTED);
			assert.match(await rig.messageIn(CALM_WINDOW), SUSPECTED);
			assert.equal(await rig.isTheSamePage(), true, 'WebKit ended the script, not the page');
			assert.deepEqual(await rig.places(), places);
			await rig.assertThatTheDeckPlaysOn();
			await sleep(3000);
			assert.equal((await rig.stateOf('calm-1')).status, 'stopped');

			await rig.loadAgain(CALM_WINDOW);
			assert.equal((await rig.stateOf('flooding-1')).status, 'stopped');
			await rig.loadAgain(FLOODING_WINDOW);
		});

		it('says so as well when the page lost an update meanwhile', async () => {
			await rig.openedLongAgo();
			await rig.loseAnUpdate();
			await rig.flood(FLOODING_WINDOW, 'a loop');
			await rig.stops('flooding-1', 'suspected');
			await rig.loopEnds();

			assert.match(await rig.messageIn(FLOODING_WINDOW), SUSPECTED);
			await rig.loadAgain(FLOODING_WINDOW);
			await rig.loadAgain(CALM_WINDOW);
		});

		it('stops the module that hangs also when it makes it look like another one', async () => {
			await rig.openedLongAgo();
			await rig.flood(FLOODING_WINDOW, 'a loop after it asked for the page of another module');
			await rig.stops('flooding-1', 'suspected');
			await rig.stops('calm-1', 'suspected');
			await rig.loopEnds();

			await rig.assertThatTheDeckPlaysOn();
			await rig.loadAgain(FLOODING_WINDOW);
			await rig.loadAgain(CALM_WINDOW);
		});

		it('leaves the app alone when a module hangs in a window of its own', async () => {
			const [mainWindow] = await rig.app.ui.windows();
			await rig.markThePage();
			await rig.app.inspect.call('pop_out_module', {
				instanceId: 'flooding-1',
				moduleId: FLOODING
			});
			const popOut = await waitUntil('its window', async () =>
				(await rig.app.ui.windows()).find((handle) => handle !== mainWindow)
			);
			await rig.app.ui.switchToWindow(popOut);
			await rig.isAlive('main');

			await rig.flood('main', 'a loop');
			await rig.stops('flooding-1', 'hung');
			await rig.loopEnds();

			assert.equal(await rig.messageIn('main'), HUNG);
			await rig.app.ui.switchToWindow(mainWindow);
			assert.equal(await rig.messageIn(FLOODING_WINDOW), HUNG);
			assert.equal(await rig.isTheSamePage(), true);
			await rig.isAlive(CALM_WINDOW);
			await rig.assertThatTheDeckPlaysOn();
			await rig.loadAgain(FLOODING_WINDOW);
		});

		describe('and a page that can do nothing about it', () => {
			const HELD_UP_MS = 15_000;
			const busy: ChildProcess[] = [];
			let suspended: number[] = [];

			const isLeftAlone = async () => {
				for (const windowId of ['flooding-1', 'calm-1']) {
					assert.equal((await rig.stateOf(windowId)).status, 'running', windowId);
				}
				await rig.isAlive(FLOODING_WINDOW);
				await rig.isAlive(CALM_WINDOW);
			};

			const endBusyLoops = () => {
				for (const child of busy.splice(0)) child.kill();
			};

			afterEach(() => {
				for (const id of suspended) process.kill(id, 'SIGCONT');
				suspended = [];
				endBusyLoops();
			});

			it('is left alone when the system holds its process', async () => {
				suspended = await webProcessIds(rig.app.dataDir);
				assert.ok(suspended.length > 0);
				for (const id of suspended) process.kill(id, 'SIGSTOP');

				await sleep(HELD_UP_MS);
				for (const id of suspended.splice(0)) process.kill(id, 'SIGCONT');

				await isLeftAlone();
			});

			it('is left alone when the computer hardly has time for it', async () => {
				const pages = await webProcessIds(rig.app.dataDir);
				const onOneCore = (id: number) =>
					assert.equal(spawnSync('taskset', ['-acp', '0', String(id)]).status, 0);
				pages.forEach(onOneCore);
				for (let i = 0; i < 12; i++) {
					const loop = `const end = Date.now() + 60_000; while (Date.now() < end);`;
					const child = spawn(process.execPath, ['--eval', loop]);
					busy.push(child);
					onOneCore(child.pid!);
				}

				await sleep(HELD_UP_MS);
				// A module that was stopped stays stopped. With the loops, the page of a slow computer
				// has no time to say that it is alive.
				endBusyLoops();

				await isLeftAlone();
			});
		});
	}
);

/** Waits until the web process ended and the page of the window is there again. */
const comesBack = async (rig: Awaited<ReturnType<typeof openApp>>, scope: string) => {
	await waitUntil(
		'the page to come back',
		async () => (await rig.isTheSamePage()) === false,
		ENDED_WITHIN_MS
	);
	return rig.messageIn(scope);
};

describe(
	'a module that hangs again each time the web view stops it',
	{ skip: process.platform !== 'linux' && 'WebKitGTK only' },
	() => {
		let rig: Awaited<ReturnType<typeof openApp>>;

		before(
			async () => {
				rig = await openApp({}, { outlivesPage: true });
			},
			{ timeout: 120_000 }
		);

		after(() => rig?.app.stop());

		// Mostly in a new web process. But a page that gets a turn between two loops closes the frame
		// of the module itself, and then the app has nothing to end.
		it('is stopped, and the page of the app comes back', async () => {
			const places = await rig.places();

			await rig.openedLongAgo();
			await rig.flood(FLOODING_WINDOW, 'a loop after every cut');
			await rig.stops('flooding-1', 'suspected');

			assert.match(await rig.messageIn(FLOODING_WINDOW), SUSPECTED);
			assert.deepEqual(await rig.places(), places);
			await rig.assertThatTheDeckPlaysOn();
			await rig.loadAgain(FLOODING_WINDOW);
			await rig.loadAgain(CALM_WINDOW);
		});

		// WebKit goes on to lose every script of the app then, though nothing computes any more. In
		// the main window the clock of the status bar ends that. Here the app opens the page again,
		// unless something in the page still runs, such as the drawing of its new window.
		it('is stopped the same way after one loop in a window where nothing else happens', async () => {
			await rig.markThePage();
			await rig.app.inspect.call('pop_out_module', {
				instanceId: 'flooding-1',
				moduleId: FLOODING
			});
			rig.workIn('module-flooding-1');
			await rig.isAlive('main');
			await rig.markThePage();

			await rig.flood('main', 'a loop, and nothing after it');
			await rig.stops('flooding-1', 'hung');

			assert.equal(await rig.messageIn('main'), HUNG);
			rig.workIn('main');
			assert.equal(await rig.isTheSamePage(), true);
			await rig.isAlive(CALM_WINDOW);
			await rig.assertThatTheDeckPlaysOn();
		});
	}
);

// Nothing tells which module it was, or whether it was one.
describe(
	'the modules in a page whose web process crashes',
	{ skip: process.platform !== 'linux' && 'WebKitGTK only' },
	() => {
		let rig: Awaited<ReturnType<typeof openApp>>;

		before(
			async () => {
				rig = await openApp({}, { outlivesPage: true });
			},
			{ timeout: 120_000 }
		);

		after(() => rig?.app.stop());

		it('are stopped at the first crash, and the page of the app comes back', async () => {
			const places = await rig.places();
			await rig.markThePage();

			await rig.openedLongAgo();
			assert.equal(await killWebProcesses(rig.app.dataDir), 1);
			await rig.stops('flooding-1', 'suspected');
			await rig.stops('calm-1', 'suspected');

			assert.match(await comesBack(rig, FLOODING_WINDOW), SUSPECTED);
			assert.match(await rig.messageIn(CALM_WINDOW), SUSPECTED);
			assert.deepEqual(await rig.places(), places);
			await rig.assertThatTheDeckPlaysOn();
			await rig.loadAgain(FLOODING_WINDOW);
			await rig.loadAgain(CALM_WINDOW);
		});

		it('go on when another one opened right before it', async () => {
			await rig.openedLongAgo();
			await rig.install(LOOPING, moduleScript('flooding'));
			await rig.isAlive(scopeOf('looping-1'));
			await rig.markThePage();

			assert.equal(await killWebProcesses(rig.app.dataDir), 1);
			await rig.stops('looping-1', 'hung');

			assert.equal(await comesBack(rig, scopeOf('looping-1')), HUNG);
			await rig.isAlive(FLOODING_WINDOW);
			await rig.isAlive(CALM_WINDOW);
			await rig.assertThatTheDeckPlaysOn();
		});

		it('go on when the page of another one in a window of its own crashes', async () => {
			const [mainId] = await webProcessIds(rig.app.dataDir);
			await rig.markThePage();
			await rig.app.inspect.call('pop_out_module', {
				instanceId: 'flooding-1',
				moduleId: FLOODING
			});
			rig.workIn('module-flooding-1');
			await rig.isAlive('main');
			await rig.markThePage();

			const ids = await webProcessIds(rig.app.dataDir);
			process.kill(
				ids.find((id) => id !== mainId)!,
				'SIGKILL'
			);
			await rig.stops('flooding-1', 'hung');

			assert.equal(await comesBack(rig, 'main'), HUNG);
			rig.workIn('main');
			assert.equal(await rig.isTheSamePage(), true);
			await rig.isAlive(CALM_WINDOW);
			await rig.assertThatTheDeckPlaysOn();
		});
	}
);

describe(
	'a module that no limit of the web view stops',
	{ skip: process.platform !== 'linux' && 'WebKitGTK only' },
	() => {
		let rig: Awaited<ReturnType<typeof openApp>>;

		before(
			async () => {
				// Without the limit on scripts, and with less memory than the 2 GB that a page gets.
				rig = await openApp(
					{ JSC_watchdog: '0', STREAMLINE_PAGE_MEMORY_MB: '600' },
					{ outlivesPage: true }
				);
			},
			{ timeout: 120_000 }
		);

		after(() => rig?.app.stop());

		it('is stopped with its web process, and the page of the app comes back', async () => {
			const places = await rig.places();
			await rig.markThePage();

			await rig.openedLongAgo();
			await rig.flood(FLOODING_WINDOW, 'a loop');
			await rig.stops('flooding-1', 'suspected');

			assert.match(await comesBack(rig, FLOODING_WINDOW), SUSPECTED);
			assert.deepEqual(await rig.places(), places);
			await rig.assertThatTheDeckPlaysOn();
			await rig.loadAgain(FLOODING_WINDOW);
			await rig.loadAgain(CALM_WINDOW);
		});

		it('is stopped the same way when it fills the memory', async () => {
			await rig.markThePage();

			await rig.flood(FLOODING_WINDOW, 'memory');
			await rig.stops('flooding-1', 'suspected');

			assert.match(await comesBack(rig, FLOODING_WINDOW), SUSPECTED);
			await rig.assertThatTheDeckPlaysOn();
			const [page] = await webProcessIds(rig.app.dataDir);
			assert.ok((await memoryOf(page)) < 600);
		});
	}
);
