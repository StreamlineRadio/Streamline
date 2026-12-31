import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startApp, type RunningApp } from './app.ts';
import { COMPILE_TIMEOUT_MS } from './load-module.ts';
import { moduleScript, packBackgroundModule } from './module-package.ts';
import { waitUntil } from './wait.ts';

const MODULE = 'test.language';
const ENGLISH = { added: '{count} jingles added to {folder}', onlyInEnglish: 'Drop songs here' };
const DUTCH = { added: '{count} jingles toegevoegd aan {folder}' };

const IN_ENGLISH = ['en', '3 jingles added to Intro', 'Drop songs here', 'nowhere'];
const IN_DUTCH = ['nl', '3 jingles toegevoegd aan Intro', 'Drop songs here', 'nowhere'];
/** On Linux a language can be chosen apart from the region, which the locale is then for. */
const RUNS: { language: string; variables: Record<string, string>; texts: string[] }[] = [
	{ language: 'en', variables: { LANGUAGE: 'en', LC_ALL: 'en_US.UTF-8' }, texts: IN_ENGLISH },
	{ language: 'nl', variables: { LANGUAGE: 'nl', LC_ALL: 'nl_NL.UTF-8' }, texts: IN_DUTCH },
	{ language: 'nl', variables: { LANGUAGE: 'nl', LC_ALL: 'en_US.UTF-8' }, texts: IN_DUTCH },
	{ language: 'en', variables: { LANGUAGE: 'en', LC_ALL: 'nl_NL.UTF-8' }, texts: IN_ENGLISH },
	{
		language: 'en',
		variables: { LANGUAGE: '', LC_ALL: '', LC_MESSAGES: 'C.UTF-8', LANG: 'nl_NL.UTF-8' },
		texts: IN_ENGLISH
	}
];

for (const { language, variables, texts } of RUNS) {
	describe(`the language of the app for a module, with ${JSON.stringify(variables)}`, () => {
		let dataDir: string;
		let app: RunningApp;

		const run = <T>(script: string) => app.ui.executeScript<T>(script);

		before(
			async () => {
				dataDir = await mkdtemp(path.join(tmpdir(), 'streamline-e2e-'));
				app = await startApp({
					dataDir,
					environment: { STREAMLINE_AUDIO_BACKEND: 'null', ...variables }
				});
				const packageFile = path.join(dataDir, 'language.slplugin');
				await writeFile(
					packageFile,
					packBackgroundModule(MODULE, 'Language', {
						'index.js': moduleScript('language'),
						'messages/en.json': JSON.stringify(ENGLISH),
						'messages/nl.json': JSON.stringify(DUTCH)
					})
				);
				await app.inspect.call('load_module', { path: packageFile });
				const moduleWindow = {
					id: 'language-1',
					moduleId: MODULE,
					title: '',
					x: 16,
					y: 16,
					width: 400,
					height: 260,
					zIndex: 1,
					minimized: false,
					settingsJson: '{}'
				};
				const layout = {
					id: 'e2e',
					name: 'E2E',
					isActive: true,
					createdAt: 0,
					updatedAt: 0,
					instances: [moduleWindow]
				};
				await app.inspect.call('rpc', { command: 'layout_save', args: { layout } });
				await app.ui.reload();
			},
			{ timeout: 120_000 }
		);

		after(async () => {
			await app?.stop();
			await rm(dataDir, { recursive: true, force: true, maxRetries: 5 });
		});

		it('is the same in the window around it, on its page and in its logic', async () => {
			await run(
				`window.addEventListener('message', ({ data }) => {
					if (data.shown) window.shown = data.shown;
				});
				return null;`
			);
			const shown = await waitUntil(
				'the module',
				() => run<Record<string, string[]> | null>('return window.shown ?? null;'),
				COMPILE_TIMEOUT_MS
			);

			const around = await run<string>('return document.documentElement.lang;');
			assert.deepEqual(
				{ around, ...shown },
				{ around: language, page: texts, logic: texts, browser: [language] }
			);
		});
	});
}
