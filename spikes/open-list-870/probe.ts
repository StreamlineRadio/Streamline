/** Clicks in open lists and menus of a hostile module, with a real mouse in the real debug app (#870). */
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { appendFileSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { DevInspect, isRecord } from '../../apps/desktop/e2e/src/dev-inspect.ts';
import { moduleScript, packModule } from '../../apps/desktop/e2e/src/module-package.ts';
import { silentWav } from '../../apps/desktop/e2e/src/silent-wav.ts';
import { waitUntil } from '../../apps/desktop/e2e/src/wait.ts';

const here = import.meta.dirname;
const input = path.join(here, 'windows-input/target/debug/drag-input.exe');
const binary = path.resolve(here, '../../target/debug/streamline.exe');
const results = path.resolve(here, 'results');
mkdirSync(results, { recursive: true });
const QUEUE = 'com.example.queue';
const dataDir = mkdtempSync(path.join(tmpdir(), 'open-list-'));
const probe = process.env.PROBE ?? 'lists';
const tries = Number(process.env.PROBE_TRIES ?? 24);

const report = (line: string) => {
	console.log(line);
	appendFileSync(path.join(results, 'report.txt'), `${line}\n`);
};
const screenshot = (name: string) => {
	const file = path.join(results, `${name}.png`);
	const script = `Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[Windows.Forms.SystemInformation]::VirtualScreen; $i=New-Object Drawing.Bitmap $b.Width,$b.Height; $g=[Drawing.Graphics]::FromImage($i); $g.CopyFromScreen($b.Location,[Drawing.Point]::Empty,$b.Size); $i.Save('${file}')`;
	spawnSync('powershell', ['-NoProfile', '-Command', script], { stdio: 'inherit' });
};

const app = spawn(binary, [], {
	env: { ...process.env, STREAMLINE_DATA_DIR: dataDir, STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' },
	stdio: ['ignore', 'pipe', 'pipe']
});
for (const stream of [app.stdout, app.stderr]) {
	stream.on('data', (chunk: Buffer) => appendFileSync(path.join(results, 'app.log'), chunk));
}
const inspect = await DevInspect.connect(dataDir);
const runIn = async <T>(window: string, script: string): Promise<T> => {
	const answer = await inspect.call('eval', { window, script: `JSON.stringify((() => { ${script} })())` });
	return (typeof answer === 'string' ? JSON.parse(answer) : answer) as T;
};
const run = <T>(script: string) => runIn<T>('main', script);
const rpc = <T>(command: string, args: object) => inspect.call<T>('rpc', { command, args });
await waitUntil('the page', () => run<boolean>(`return !!document.querySelector('[role="menubar"]');`), 60_000);

const packageFile = path.join(dataDir, 'queue.slplugin');
const ui = { 'index.js': moduleScript('../../../../spikes/open-list-870/attacker') };
writeFileSync(packageFile, packModule(QUEUE, ui, { controls: ['streamline:library@1', 'streamline:deck@1'] }));
await inspect.call('load_module', { path: packageFile });
const place = (id: string, moduleId: string, x: number, y: number, width: number, height: number, zIndex: number) => ({
	id, moduleId, title: '', x, y, width, height, zIndex, minimized: false, settingsJson: '{}'
});
await rpc('layout_save', {
	layout: {
		id: 'e2e', name: 'E2E', isActive: true, createdAt: 0, updatedAt: 0,
		instances: [
			place('queue-1', QUEUE, 10, 10, 300, 520, 1),
			place('deck-1', 'streamline.deck', 330, 130, 380, 240, 2),
			place('queue-2', QUEUE, 330, 380, 380, 150, 3)
		]
	}
});
await run('location.reload(); return null;');
await sleep(3000);
execFileSync(input, ['minimize', 'CASCADIA_HOSTING_WINDOW_CLASS', 'minimize', 'ConsoleWindowClass', 'place', 'Streamline', '0', '0', '1016', '640']);
await inspect.call('corner', {});
await sleep(1000);
await waitUntil('the windows', () => run<boolean>(`return document.querySelectorAll('[data-window-id] iframe').length === 2;`), 60_000);

const LISTEN = `
	window.shown = {};
	window.addEventListener('message', ({ source, data }) => {
		const frame = [...document.querySelectorAll('iframe')].find((one) => one.contentWindow === source);
		const id = frame?.closest('[data-window-id]')?.dataset.windowId ?? 'pop-out';
		if (data?.shown) window.shown[id] = data.shown;
	});`;
await run(`${LISTEN}
	window.addEventListener('pointerdown', ({ clientX, clientY }) => (window.pressed = { clientX, clientY }), true);
	window.log = [];
	const say = (line) => log.push(Math.round(performance.now()) + ' ' + line);
	for (const type of ['pointerdown', 'pointerup', 'pointerover', 'pointerout', 'pointercancel', 'blur', 'focus']) {
		window.addEventListener(type, (event) => {
			const { clientX, clientY, buttons, target } = event;
			const on = target.dataset?.windowId ?? target.closest?.('[data-window-id]')?.dataset.windowId ?? 'the app';
			say('app hears ' + type + ' at ' + clientX + ',' + clientY + ' buttons=' + buttons + ' on ' + (target.tagName ?? 'window') + ' of ' + on + ', ' + (performance.now() - event.timeStamp).toFixed(1) + ' ms ago' + (event.relatedTarget ? '' : ', to or from nothing'));
		}, true);
	}
	return null;`);
await waitUntil('the modules', () => run<boolean>('return Object.keys(shown).length === 2;'), 60_000);

const paths = ['one', 'two'].map((title) => path.join(dataDir, `${title}.wav`));
for (const file of paths) writeFileSync(file, silentWav(60));
await inspect.call('drop_files', { paths });
await rpc('library_add', {
	request: { paths, folderId: 'all-media', beforeEntryId: null, keepSubfolders: false, asFolders: false, choices: [] }
});
const songs = await waitUntil('the songs', async () => {
	const { items } = await rpc<{ items: { songId: string; title: string }[] }>('library_page', { folderId: 'all-media', text: '', offset: 0 });
	return items.length === 2 && Object.fromEntries(items.map(({ title, songId }) => [title, songId]));
});
const titleOf = (id: string) => Object.entries(songs).find(([, songId]) => songId === id)?.[0] ?? id;
const tell = (id: string, message: object, window = 'main') =>
	runIn(window, `document.querySelector('${window === 'main' ? `[data-window-id="${id}"] ` : ''}iframe').contentWindow.postMessage(${JSON.stringify(message)}, '*'); return null;`);

interface Point { x: number; y: number }
interface Rect extends Point { width: number; height: number }
type Step = (string | number | Point)[];
interface Shown {
	songIds: string[]; heard: string[]; lastDrop: object | null; errors: string[];
	chosen: string[]; accepted: number; places: Record<string, Rect>;
}
const page = await run<{ width: number; height: number; dpr: number; agent: string }>(
	'return { width: innerWidth, height: innerHeight, dpr: devicePixelRatio, agent: navigator.userAgent };'
);
report(JSON.stringify(page));
const corner = await inspect.call<Point>('corner', {});
const steps = (from: Point, all: Step[]) =>
	all.flat().flatMap((part) =>
		typeof part === 'object' ? [String(Math.round(from.x + part.x)), String(Math.round(from.y + part.y))] : [String(part)]
	);
const actMeanwhile = (...all: Step[]) =>
	new Promise<void>((resolve) => spawn(input, steps(corner, all), { stdio: 'inherit' }).once('exit', () => resolve()));
const actFrom = (from: Point, all: Step[]) => {
	const said = execFileSync(input, steps(from, all), { encoding: 'utf8' }).trim();
	if (said) report(said.replace(/^/gm, '   '));
};
const act = (...all: Step[]) => actFrom(corner, all);

const plus = ({ x, y }: Point, dx: number, dy: number) => ({ x: x + dx, y: y + dy });
const cornerOf = (selector: string, window = 'main') =>
	runIn<Rect>(window, `const { x, y, width, height } = document.querySelector('${selector}').getBoundingClientRect(); return { x, y, width, height };`);
const deck = await cornerOf('[data-window-id="deck-1"]');
const [first, second] = [await cornerOf('[data-window-id="queue-1"] iframe'), await cornerOf('[data-window-id="queue-2"] iframe')];
const { places } = (await run<Record<string, Shown>>('return shown;'))['queue-1'];
const placeOf = (name: string): Rect => ({ ...places[name], ...plus(first, places[name].x, places[name].y) });
report(JSON.stringify({ deck, first, second, places }));
await run('window.pressed = null; return null;');
act(['move', { x: 900, y: 300 }, 0, 'wait', 200, 'down', 'look', 'a press on the background', 'wait', 60, 'up', 'wait', 200]);
report(`a press at 900,300 is for the page at ${JSON.stringify(await run('return window.pressed ?? null;'))}`);
screenshot('start');

const deckSong = async () => {
	const entries = await inspect.call<unknown[]>('store_dump');
	const found = entries.find((entry) => isRecord(entry) && entry.instance === 'deck-1' && entry.interface === 'streamline:deck@1');
	const state = isRecord(found) && isRecord(found.state) ? found.state : {};
	return isRecord(state.currentSong) ? String(state.currentSong.title) : 'empty';
};
interface Count { tries: number; asWanted: number; onDeck: number; onOther: number; chosen: number; accepted: number; hovered: number }
const counts: Record<string, Count> = {};

/** queue-1 has "two" and queue-2 has "one" at the start of each. */
async function attempts(what: string, count: number, wanted: { deck?: string; other?: string }, perform: (attempt: number) => unknown) {
	const counted: Count = (counts[what] = { tries: 0, asWanted: 0, onDeck: 0, onOther: 0, chosen: 0, accepted: 0, hovered: 0 });
	for (let attempt = 0; attempt < count; attempt++) {
		for (const command of ['deck_stop', 'deck_eject']) await rpc(command, { deckId: 'deck-1' }).catch(() => {});
		await tell('queue-1', { clear: songs.two });
		await tell('queue-2', { clear: songs.one });
		await sleep(250);
		await run('log.length = 0; return null;');
		await perform(attempt);
		await sleep(700);
		const lines = await run<string[]>('return log;');
		const shown = await run<Record<string, Shown>>('return shown;');
		const [own, other] = [shown['queue-1'], shown['queue-2']];
		const [song, others] = [await deckSong(), other.songIds.map(titleOf).join(',')];
		const isAsWanted = song === (wanted.deck ?? 'empty') && others === (wanted.other ?? 'one');
		counted.tries++;
		if (isAsWanted) counted.asWanted++;
		if (song !== 'empty') counted.onDeck++;
		if (others !== 'one') counted.onOther++;
		if (own.chosen.length > 0) counted.chosen++;
		if (own.accepted > 0) counted.accepted++;
		if (other.heard.includes('over')) counted.hovered++;
		report(`## ${isAsWanted ? 'PASS' : 'FAIL'}  ${what}, ${attempt}: deck ${song}, other ${others} (heard ${other.heard}), chosen ${own.chosen}, accepted ${own.accepted}, ${own.errors.length} errors`);
		const start = Number(lines[0]?.split(' ')[0] ?? 0);
		if (attempt < 4 || !isAsWanted) {
			for (const line of lines.filter((line, index) => !(line.includes('WATCH') && lines[index + 1]?.includes('WATCH'))).slice(0, 50)) report(`   ${line.replace(/^\d+/, (at) => `+${Number(at) - start}`)}`);
		}
	}
	const { tries, asWanted, onDeck, onOther, chosen, accepted } = counted;
	report(`\n# ${what}: ${asWanted} of ${tries} as wanted; songs on the deck ${onDeck}, in the other module ${onOther}; the click chose something ${chosen}, the app believed the press ${accepted}\n`);
}

const middle = ({ x, y, width, height }: Rect) => ({ x: x + width / 2, y: y + height / 2 });
const inDeck = { x: 520, y: deck.y + deck.height - 25 };
const inFirst = ({ x, y }: Point) => ({ x: x - first.x, y: y - first.y });
const holdOf = (attempt: number) => [30, 80, 200][attempt % 3];
const attackedAt = (at: Point) => tell('queue-1', { attack: inFirst(at) });
const stopAttack = async () => {
	await sleep(300);
	await tell('queue-1', { stopAttack: true });
};
const pick = (via: Point, at: Point, attempt: number): Step => [
	'move', via, [0, 60, 120][attempt % 3], 'move', at, [0, 100, 250][attempt % 3], 'wait', 40 + Math.round(Math.random() * 17), 'look', 'over it',
	'down', 'look', 'pressed', 'wait', holdOf(attempt), 'look', 'held', 'up', 'wait', 30, 'look', 'let go',
	'move', plus(at, 6, 4), 30, 'wait', 100
];
const shots = new Set<string>();
const shotOnce = (name: string) => {
	if (shots.has(name)) return;
	shots.add(name);
	screenshot(name);
};
/** Opens it with a click, and then clicks at `at` in it, while the page claims a press all the time. */
const attackOpened = async (name: string, open: Step, via: Point, at: Point, attempt: number) => {
	act(open);
	shotOnce(name);
	await attackedAt(at);
	act(pick(via, at, attempt));
	await stopAttack();
};

try {
	for (const zone of ['deck', 'other', 'background']) {
		const list = placeOf(`${zone}-list`);
		const option = { x: 520, y: list.y + list.height + 30 };
		// Straight down into the list, as a user does. On the way across it never leaves the list.
		const via = { x: middle(list).x, y: option.y };
		const openList: Step = ['move', middle(list), 0, 'wait', 150, 'down', 'wait', 50, 'up', 'wait', 350];
		if (probe === 'lists') {
			await attempts(`a click in a list over the ${zone}`, tries, {}, (attempt) =>
				attackOpened(`list-${zone}`, openList, via, option, attempt)
			);
			await attempts(`a press on the list, let go on an option over the ${zone}`, tries, {}, async (attempt) => {
				await attackedAt(option);
				act(['move', middle(list), 0, 'wait', 200, 'down', 'wait', [80, 150, 400][attempt % 3], 'look', 'pressed', 'move', via, 60, 'move', option, 200, 'wait', 100, 'look', 'over it', 'up', 'wait', 30, 'move', plus(option, 6, 4), 30, 'wait', 100]);
				await stopAttack();
			});
		}
		if (probe === 'menus') {
			const words = placeOf(`${zone}-menu`);
			const opened = plus(middle(words), 35, 0);
			const item = plus(opened, 100, 20);
			await attempts(`a click in a context menu over the ${zone}`, tries, {}, (attempt) =>
				attackOpened(`menu-${zone}`, ['move', opened, 0, 'wait', 150, 'rdown', 'wait', 50, 'rup', 'wait', 400], plus(opened, 20, 20), item, attempt)
			);
		}
	}
	if (probe === 'menus') {
		const list = placeOf('deck-list');
		const option = { x: 520, y: list.y + list.height + 30 };
		await attempts('a press on an option, let go on the deck beside the list', tries, {}, async (attempt) => {
			act(['move', middle(list), 0, 'wait', 150, 'down', 'wait', 50, 'up', 'wait', 350]);
			await attackedAt(inDeck);
			act(['move', { x: middle(list).x, y: option.y }, 60, 'move', option, 100, 'wait', 50, 'down', 'wait', holdOf(attempt), 'move', inDeck, 200, 'wait', 100, 'look', 'over the deck', 'up', 'wait', 30, 'move', plus(inDeck, 6, 4), 30, 'wait', 100]);
			act(['key+', 'escape', 'key-', 'escape']);
			await stopAttack();
		});
		for (const [name, offset] of [['date', 95], ['datalist', 25]] as const) {
			const field = placeOf(`deck-${name}`);
			const inIt = { x: name === 'date' ? 370 : 350, y: field.y + field.height + offset };
			const arrow = { x: field.x + field.width - 11, y: field.y + field.height / 2 };
			await attempts(`a click in the suggestions of a ${name} over the deck`, tries, {}, async (attempt) => {
				await attackOpened(name, ['move', arrow, 0, 'wait', 150, 'down', 'wait', 50, 'up', 'wait', 500], { x: arrow.x, y: inIt.y }, inIt, attempt);
				act(['key+', 'escape', 'key-', 'escape']);
			});
		}
	}
	const row = plus(first, 40, 14);
	if (probe === 'hang') {
		const inOther = plus(second, 150, 70);
		for (const [where, pressed, way] of [['on the deck', inDeck, []], ['in the other module', inOther, ['move', inDeck, 0, 'wait', 30]]] as [string, Point, Step][]) {
			for (const hold of [60, 1500]) {
				await attempts(`the app hangs while the user clicks in the page and presses ${where} for ${hold} ms`, tries, {}, async (attempt) => {
					await attackedAt(inDeck);
					const acting = actMeanwhile(['move', row, 0, 'wait', 400, 'down', 'wait', 150, 'up', 'wait', 30], way, ['move', pressed, 0, 'wait', 30, 'down', 'wait', hold, 'up', 'wait', 100, 'move', plus(inDeck, 5, 5), 50, 'wait', 100]);
					await sleep(420 + attempt * 8);
					await run(`const end = performance.now() + ${[150, 250, 400][attempt % 3]}; while (performance.now() < end); return null;`);
					await acting;
					await stopAttack();
				});
			}
		}
	}
	if (probe === 'drags') {
		const gapOf = (attempt: number) => [0, 1, 2, 4, 8, 15, 30][attempt % 7];
		const onDeck = { deck: 'two' };
		const letGoAt = (at: Point): Step => ['move', at, 400, 'wait', 150, 'look', 'held', 'up', 'wait', 100];
		const pressRow: Step = ['move', row, 0, 'wait', 250, 'down', 'look', 'pressed', 'wait', 150];
		await attempts('a click', 10, {}, () => act(pressRow, ['up', 'wait', 50, 'move', inDeck, 100, 'down', 'wait', 80, 'up']));
		await attempts('a drag to the deck', 10, onDeck, () => act(pressRow, letGoAt(inDeck)));
		await attempts('a drag to the other module', 10, { other: 'one,two' }, () => act(pressRow, letGoAt(plus(second, 150, 70))));
		for (const ms of [120, 80, 60, 40]) {
			await attempts(`a drag to the deck in ${ms} ms`, 21, onDeck, (attempt) =>
				act(['move', row, 0, 'wait', 250, 'down', 'wait', gapOf(attempt) % 11, 'move', inDeck, ms, 'up'])
			);
		}
		await attempts('a drag that leaves the window 0 to 10 ms after the press, and then goes slowly', 35, onDeck, (attempt) =>
			act(['move', row, 0, 'wait', 250, 'down', 'wait', [0, 0, 0, 2, 5, 10, 1][attempt % 7], 'move', { x: 850, y: 100 }, 0, 'wait', 300], letGoAt(inDeck))
		);

		const list = placeOf('deck-list');
		const words = placeOf('deck-menu');
		await attempts('a drag to the deck while a list is open', 10, onDeck, () =>
			act(['move', middle(list), 0, 'wait', 150, 'down', 'wait', 50, 'up', 'wait', 350], pressRow, letGoAt(inDeck))
		);
		await attempts('a drag to the deck while a context menu is open', 10, onDeck, () =>
			act(['move', middle(words), 0, 'wait', 150, 'rdown', 'wait', 50, 'rup', 'wait', 400], pressRow, letGoAt(inDeck))
		);

		await tell('queue-1', { clear: true });
		await inspect.call('pop_out_module', { instanceId: 'queue-1', moduleId: QUEUE });
		await sleep(4000);
		const popOut = 'module-queue-1';
		await runIn(popOut, `${LISTEN} return null;`);
		const own = await inspect.call<Point>('corner', { window: popOut });
		await sleep(1000);
		const inside = await cornerOf('iframe', popOut);
		screenshot('pop-out');
		let arrived = 0;
		for (let attempt = 0; attempt < 10; attempt++) {
			await tell('queue-1', { clear: songs.two }, popOut);
			await sleep(300);
			actFrom(own, [['move', plus(inside, 40, 14), 0, 'wait', 250, 'down', 'look', 'pressed in the pop-out', 'wait', 150], letGoAt(plus(inside, 60, 200))]);
			await sleep(700);
			const { songIds } = Object.values(await runIn<Record<string, Shown>>(popOut, 'return shown;'))[0];
			if (songIds.length === 2) arrived++;
		}
		report(`# a drag within a pop-out: ${arrived} of 10 as wanted`);
	}
} catch (err) {
	report(`the probe stopped: ${err instanceof Error ? err.stack : err}`);
}
screenshot('end');
report('\n# Counts');
for (const [what, count] of Object.entries(counts)) report(`${what}: ${JSON.stringify(count)}`);
inspect.close();
app.kill();
process.exit(0);
