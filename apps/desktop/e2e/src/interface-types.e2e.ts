import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import type { HostApi } from '@streamline/components/host-api';
import ts from 'typescript';
import { startApp, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packModule } from './module-package.ts';
import { taggedSilentWav } from './silent-wav.ts';
import { waitUntil } from './wait.ts';

const SHELL_TIMEOUT_MS = 30_000;
const SONG_SECONDS = 3;
const RECORDER = 'com.example.recorder';
const DECK = 'streamline:deck@1';
const LIBRARY = 'streamline:library@1';
const MASTER = 'streamline:master@1';
const NOW_PLAYING_SOURCE = 'streamline:now-playing-source@1';
const INTERFACES = [DECK, LIBRARY, MASTER, NOW_PLAYING_SOURCE];
/** What a page gets too, and what no type has, because it is for the app itself. */
const FOR_THE_APP_ITSELF: Record<string, string[]> = {
	[DECK]: ['meter'],
	[LIBRARY]: ['undoSortFolderId', 'undoFolders', 'undoSongs']
};

interface Shown {
	instances: Record<
		string,
		{ interface: string; state: Record<string, unknown>; changes: object[] }
	>;
	events: { interface: string; event: string; payload: unknown }[];
	answers: Record<number, { value: unknown } | { refused: { kind: string } }>;
}

/** A value that the app sent, and the type that it should have. */
interface Sent {
	type: string;
	value: unknown;
}

const moduleWindow = (id: string, moduleId: string, x: number, zIndex: number) => ({
	id,
	moduleId,
	title: '',
	x,
	y: 16,
	width: 420,
	height: 240,
	zIndex,
	minimized: false,
	settingsJson: '{}'
});

/** What TypeScript says about these values, each written out as the type that it should have. */
function problemsOf(sent: Sent[]): string[] {
	const lines = [
		"import type { AppInterfaces } from '@streamline/components/host-api';",
		...sent.map(({ type, value }) => `(${JSON.stringify(value)}) satisfies ${type};`)
	];
	// It isn't on the disk. In this folder it finds the package.
	const fileName = path.join(import.meta.dirname, 'what-the-app-sent.ts');
	const options: ts.CompilerOptions = {
		target: ts.ScriptTarget.ES2024,
		module: ts.ModuleKind.NodeNext,
		strict: true,
		noEmit: true,
		skipLibCheck: true,
		types: []
	};
	const host = ts.createCompilerHost(options);
	const { getSourceFile, fileExists } = host;
	host.fileExists = (name) => name === fileName || fileExists(name);
	host.getSourceFile = (name, ...others) =>
		name === fileName
			? ts.createSourceFile(name, lines.join('\n'), ts.ScriptTarget.ES2024)
			: getSourceFile(name, ...others);
	return ts.getPreEmitDiagnostics(ts.createProgram([fileName], options, host)).map((problem) => {
		const line = problem.file?.getLineAndCharacterOfPosition(problem.start ?? 0).line ?? 0;
		return `${ts.flattenDiagnosticMessageText(problem.messageText, '\n')}\n${lines[line]}`;
	});
}

/** The fields in all these values, such as `.currentSong.artist`, that were null every time. */
function fieldsWithoutValue(sent: Sent[]): string[] {
	const fields = new Map<string, boolean>();
	const look = (place: string, value: unknown) => {
		if (Array.isArray(value)) value.forEach((item) => look(`${place}[]`, item));
		else if (typeof value === 'object' && value !== null) {
			for (const [name, inside] of Object.entries(value)) {
				const field = `${place}.${name}`;
				fields.set(field, fields.get(field) || inside !== null);
				look(field, inside);
			}
		}
	};
	for (const { type, value } of sent) look(type.replace(/^Partial<(.*)>$/, '$1'), value);
	return [...fields].filter(([, hasValue]) => !hasValue).map(([field]) => field);
}

/** The types of the SDK next to what really comes out of the app, in the page of a module. */
describe('the types of the interfaces of the app', () => {
	let dataDir: string;
	let music: string;
	let app: RunningApp;
	let lastId = 0;
	const sent: Sent[] = [];

	const run = <T>(script: string, ...args: unknown[]) => app.ui.executeScript<T>(script, ...args);
	const inApp = <T>(command: string, args: object) => app.inspect.call<T>('rpc', { command, args });
	const shown = () =>
		waitUntil('the recorder', () => run<Shown | null>('return window.shown ?? null;'));
	const stateOf = async (instance: string, name: string) =>
		(await shown()).instances[`${instance} ${name}`]?.state ?? {};
	const deck = () => stateOf('deck-1', DECK);
	const heard = (event: string) =>
		waitUntil(
			event,
			async () => (await shown()).events.some((candidate) => candidate.event === event),
			SHELL_TIMEOUT_MS
		);

	/** Sends a command from the page, and keeps its answer. */
	const send = (async (instance: string, name: string, command: string, payload?: object) => {
		const id = ++lastId;
		await run(
			`document.querySelector('iframe').contentWindow.postMessage(arguments[0], '*');
			return null;`,
			{ id, instance, interfaceName: name, command, payload }
		);
		const answer = await waitUntil(
			`the answer to ${command}`,
			async () => (await shown()).answers[id]
		);
		assert.ok('value' in answer, `${command}: ${JSON.stringify(answer)}`);
		const type = `ReturnType<AppInterfaces['${name}']['commands']['${command}']>`;
		sent.push({ type, value: answer.value });
		return answer.value;
	}) as HostApi['rpc'];

	before(
		async () => {
			dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
			music = path.join(dataDir, 'music');
			await mkdir(music);
			for (const name of ['one', 'two', 'gone']) {
				const song = taggedSilentWav(SONG_SECONDS, name, 'The Artist', 'The Album');
				await writeFile(path.join(music, `${name}.wav`), song);
			}
			const packageFile = path.join(dataDir, 'recorder.slplugin');
			const ui = { 'index.js': moduleScript('recorder') };
			await writeFile(packageFile, packModule(RECORDER, ui, { controls: INTERFACES }));
			app = await startApp({
				dataDir,
				environment: { STREAMLINE_AUDIO_BACKEND: 'null', LANGUAGE: 'en' }
			});
			await waitUntil(
				'the menu bar',
				async () => (await app.ui.text('[role="menubar"]')).includes('Help'),
				SHELL_TIMEOUT_MS
			);
			await app.inspect.call('load_module', { path: packageFile });
			const instances = [
				moduleWindow('deck-1', 'streamline.deck', 16, 1),
				moduleWindow('recorder-1', RECORDER, 450, 2)
			];
			await inApp('layout_save', {
				layout: { id: 'e2e', name: 'E2E', isActive: true, createdAt: 0, updatedAt: 0, instances }
			});
			await app.ui.reload();
			await run(
				`window.addEventListener('message', ({ data }) => {
					if (data?.shown) window.shown = data.shown;
				});
				return null;`
			);
			await waitUntil(
				'the deck and the library',
				async () =>
					(await deck()).isReady === false &&
					(await stateOf('library', LIBRARY)).revision !== undefined,
				COMPILE_TIMEOUT_MS
			);
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
	});

	it('gets answers to every command of the library', async () => {
		const outer = await send('library', LIBRARY, 'createFolder', { name: 'B' });
		const inside = { parentId: outer, name: 'Inside' };
		const inner = await send('library', LIBRARY, 'createFolder', inside);
		const other = await send('library', LIBRARY, 'createFolder', { name: 'A' });
		await inApp('library_sort_folders', { parentId: null });
		await waitUntil(
			'the sorted folders',
			async () => (await stateOf('library', LIBRARY)).undoFolders === 'sort'
		);

		const paths = [music, 'relative.wav', path.join(dataDir, 'nothing.wav')];
		const request = { paths, folderId: outer };
		const { importId } = await send('library', LIBRARY, 'addFiles', { request });
		assert.ok(importId !== null);
		await heard('listsChanged');
		await waitUntil('the end of the add', async () => {
			const { imports, revision } = await stateOf('library', LIBRARY);
			return (imports as unknown[]).length === 0 && (revision as number) > 0;
		});
		await send('library', LIBRARY, 'stopAdding', { importId });
		await inApp('library_sort', { folderId: outer, field: 'title', direction: 'ascending' });

		const query = { folderId: outer, text: 'artist', offset: 0, limit: 10 };
		const page = await send('library', LIBRARY, 'readList', { query });
		assert.equal(page.total, 3);
		const [gone, one, two] = page.entries.map(({ song }) => song);
		const songs = [{ id: one.id }, { path: two.path }, { id: 'none' }];
		await send('library', LIBRARY, 'findSongs', { songs });

		const added = await send('library', LIBRARY, 'addEntries', {
			request: { folderId: inner, songs: [one.id, 'none', two.id] }
		});
		assert.deepEqual(
			added.map((entry) => entry !== null),
			[true, false, true]
		);
		const [entry] = added;
		assert.ok(entry !== null);
		const moved = await send('library', LIBRARY, 'moveEntries', {
			request: { fromFolderId: inner, entries: [entry, 9_999], toFolderId: other }
		});
		assert.deepEqual(
			moved.map((id) => id !== null),
			[true, false]
		);
		await send('library', LIBRARY, 'removeEntries', { folderId: other, entries: [entry] });
		await send('library', LIBRARY, 'renameFolder', { folderId: other, name: 'C' });
		const toInner = { folderId: other, parentId: inner };
		await send('library', LIBRARY, 'moveFolder', { request: toInner });
		await send('library', LIBRARY, 'deleteFolder', { folderId: other });

		await rm(gone.path);
		await send('deck-1', DECK, 'load', { song: gone.id });
		await heard('loadFailed');
		await send('library', LIBRARY, 'removeSongs', { songs: [gone.id] });
		await send('library', LIBRARY, 'deleteFiles', { songs: [two.id, 'none'], permanently: true });
	});

	it('gets answers to every command of a deck', async () => {
		const query = { folderId: 'all-media', offset: 0 };
		const { entries } = await send('library', LIBRARY, 'readList', { query });
		const song = entries[0].song.id;
		await send('deck-1', DECK, 'loadIfIdle', { song });
		await waitUntil('the song', async () => (await deck()).isReady === true);
		await send('deck-1', DECK, 'loadIfIdle', { song });
		await send('deck-1', DECK, 'setVolume', { volume: 0.5 });
		await send('deck-1', DECK, 'seek', { seconds: 1 });
		await send('deck-1', DECK, 'play');
		await heard('nearEnd');
		await heard('ended');

		await send('deck-1', DECK, 'load', { song });
		await waitUntil('the song', async () => (await deck()).isReady === true);
		await send('deck-1', DECK, 'play');
		await send('deck-1', DECK, 'pause');
		await send('deck-1', DECK, 'stop');
		const plan = await send('deck-1', DECK, 'playAt', { frame: 0 });
		await waitUntil('the planned start', async () => (await deck()).isPlaying === true);
		await send('deck-1', DECK, 'cancelPlan', { plan });
		await send('deck-1', DECK, 'stopAt', { frame: 0, fadeMs: 100 });
		await waitUntil('an empty deck', async () => (await deck()).currentSong === null);
		await send('deck-1', DECK, 'load', { song });
		await waitUntil('the song', async () => (await deck()).isReady === true);
		await send('deck-1', DECK, 'fadeOut', { durationMs: 100 });
		await send('deck-1', DECK, 'eject');
		await waitUntil('an empty deck', async () => (await deck()).currentSong === null);
	});

	it('are those of what the app sent', async () => {
		const { instances, events } = await shown();
		const seen = Object.values(instances).map((instance) => instance.interface);
		assert.deepEqual(new Set(seen), new Set(INTERFACES));
		for (const { interface: name, state, changes } of Object.values(instances)) {
			const type = `AppInterfaces['${name}']['state']`;
			const promised = (fields: object) =>
				Object.fromEntries(
					Object.entries(fields).filter(([field]) => !FOR_THE_APP_ITSELF[name]?.includes(field))
				);
			for (const field of FOR_THE_APP_ITSELF[name] ?? []) assert.ok(field in state, field);
			sent.push({ type, value: promised(state) });
			sent.push(...changes.map((value) => ({ type: `Partial<${type}>`, value: promised(value) })));
		}
		for (const { interface: name, event, payload } of events) {
			sent.push({ type: `AppInterfaces['${name}']['events']['${event}']`, value: payload });
		}

		assert.deepEqual(problemsOf(sent), []);
	});

	/** Null fits every type that can be null, so on its own it says nothing about the other half. */
	it('are compared with a value for every field', () => {
		// The deck doesn't show it for a load that is ready within 10 ms.
		const loadingFile = `AppInterfaces['${DECK}']['state'].loadingFile`;
		assert.deepEqual(
			fieldsWithoutValue(sent).filter((field) => field !== loadingFile),
			[]
		);
	});

	it('would not be those of something else', () => {
		const type = `AppInterfaces['${NOW_PLAYING_SOURCE}']['state']`;
		const playing = { nowPlaying: null, isPlaying: true, lastStartedAt: 1 };
		const right = { ...playing, sendMetadata: true };
		assert.deepEqual(problemsOf([{ type, value: right }]), []);

		const wrong = [playing, { ...right, isLoud: true }, { ...right, isPlaying: 1 }];
		assert.equal(problemsOf(wrong.map((value) => ({ type, value }))).length, wrong.length);
	});
});
