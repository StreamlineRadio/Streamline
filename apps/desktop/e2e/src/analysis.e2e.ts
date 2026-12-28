import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { toneWav } from './tone-wav.ts';
import { waitUntil } from './wait.ts';

const ENVIRONMENT = { STREAMLINE_AUDIO_BACKEND: 'null' };
const ALL_MEDIA = 'all-media';
/** The analysis starts 10 s after the app, at the lowest priority. */
const ANALYSIS_TIMEOUT_MS = 50_000;
const SONG_SECONDS = 2;

interface Page {
	items: { songId: string; title: string }[];
}

describe('the analysis of the library in the app', () => {
	let app: RunningApp;
	let folder: string;

	const start = () => startApp({ environment: ENVIRONMENT, dataDir: path.join(folder, 'data') });

	const add = async (title: string) => {
		const file = path.join(folder, `${title}.wav`);
		await writeFile(file, toneWav(SONG_SECONDS));
		await app.inspect.call('drop_files', { paths: [file] });
		await app.inspect.call('rpc', {
			command: 'library_add',
			args: {
				request: {
					paths: [file],
					folderId: ALL_MEDIA,
					beforeEntryId: null,
					keepSubfolders: false,
					asFolders: false,
					choices: []
				}
			}
		});
	};

	const songId = (title: string) =>
		waitUntil(`${title} in the library`, async () => {
			const page = await app.inspect.call<Page>('rpc', {
				command: 'library_page',
				args: { folderId: ALL_MEDIA, text: '', offset: 0 }
			});
			return page.items.find((item) => item.title === title)?.songId;
		});

	/** How many bytes of peaks the webview gets, as a waveform asks for them. */
	const peaksOf = async (title: string) => {
		const url = `streamline-media://localhost/peaks/${await songId(title)}?level=0`;
		return waitUntil(
			`the peaks of ${title}`,
			() =>
				app.ui.executeScript<number>(
					`const response = await fetch(arguments[0]);
					return response.ok ? (await response.arrayBuffer()).byteLength : 0;`,
					url
				),
			ANALYSIS_TIMEOUT_MS
		);
	};

	before(
		async () => {
			folder = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-analysis-'));
			app = await start();
		},
		{ timeout: 120_000 }
	);

	after(async () => {
		await app?.stop();
		if (folder) await rm(folder, { recursive: true, force: true });
	});

	it('serves the peaks of a song from before a quit, and of one that is added later', async () => {
		await add('Before');
		await songId('Before');
		await app.stop();
		app = await start();

		assert.ok((await peaksOf('Before')) > 0);
		await add('Later');
		assert.ok((await peaksOf('Later')) > 0);
	});
});
