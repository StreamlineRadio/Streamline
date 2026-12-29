import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadTexts } from './texts';

const FOLDER = 'streamline-module://localhost/com.alice.jingles/abc123/messages/';

/** The message files of the module, by language. */
let files: Record<string, string>;
let consoleError: ReturnType<typeof vi.spyOn>;

const file = (messages: unknown) => JSON.stringify(messages);
const textsIn = (language: string, languages = Object.keys(files)) =>
	loadTexts(language, languages, `${FOLDER}../index.js`);
const failures = () => consoleError.mock.calls.map(([message]: unknown[]) => message);

describe('the texts of a module', () => {
	beforeEach(() => {
		files = {
			en: file({ play: 'Play', added: '{count} jingles in {folder}', about: 'About' }),
			nl: file({ play: 'Afspelen', added: '{count} jingles in de map {folder}' })
		};
		consoleError = vi.spyOn(console, 'error').mockReturnValue();
		vi.stubGlobal(
			'fetch',
			vi.fn(async (url: string) => {
				const language = url.replace(FOLDER, '').replace('.json', '');
				if (files[language] === undefined) return new Response(null, { status: 404 });
				return new Response(files[language]);
			})
		);
	});

	afterEach(() => {
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
	});

	it('are in the language of the app', async () => {
		const inDutch = await textsIn('nl');
		const inEnglish = await textsIn('en');

		expect(inDutch.text('play')).toBe('Afspelen');
		expect(inEnglish.text('play')).toBe('Play');
		expect([inDutch.language, inEnglish.language]).toEqual(['nl', 'en']);
		expect(consoleError).not.toHaveBeenCalled();
	});

	it('are in English where that language has none', async () => {
		const { text } = await textsIn('nl');

		expect(text('about')).toBe('About');
	});

	// The same as for the names and settings in the manifest.
	it.each(['de', 'nl-BE'])('are in English when the module does not have %s', async (language) => {
		const texts = await textsIn(language);

		expect(texts.text('play')).toBe('Play');
		expect(texts.language).toBe('en');
		expect(fetch).toHaveBeenCalledExactlyOnceWith(`${FOLDER}en.json`);
		expect(consoleError).not.toHaveBeenCalled();
	});

	it('are in a language with a region when the app is in that one', async () => {
		files['pt-BR'] = file({ play: 'Tocar' });

		expect((await textsIn('pt-BR')).text('play')).toBe('Tocar');
	});

	it('have the values in their places, as they are', async () => {
		const { text } = await textsIn('nl');

		expect(text('added', { count: 3, folder: '<b>$&{count}</b>' })).toBe(
			'3 jingles in de map <b>$&{count}</b>'
		);
		expect(text('added', { count: 0 })).toBe('0 jingles in de map {folder}');
	});

	it('are their key when no language has them', async () => {
		const { text } = await textsIn('nl');

		expect(text('stop')).toBe('stop');
		expect(text('toString')).toBe('toString');
	});

	it.each([
		['no JSON', '{ "play": '],
		['no object', '["Afspelen"]'],
		['nothing', 'null'],
		['too long', file({ play: 'x'.repeat(1024 * 1024) })]
	])('are in English when the file of the language is %s', async (_what, content) => {
		files.nl = content;

		const texts = await textsIn('nl');

		expect(texts.text('play')).toBe('Play');
		expect(texts.language).toBe('en');
		expect(failures()).toEqual(["messages/nl.json can't be used"]);
	});

	it('are in English when the file does not load', async () => {
		const texts = await textsIn('nl', ['en', 'nl', 'de']);
		expect(texts.text('play')).toBe('Afspelen');

		expect((await textsIn('de', ['en', 'nl', 'de'])).text('play')).toBe('Play');
		expect(failures()).toEqual(["messages/de.json can't be used"]);
	});

	it('are what is a text in a file with something else in it', async () => {
		files.nl = file({ play: { nested: 'Afspelen' }, about: 'Over' });

		const { text } = await textsIn('nl');

		expect([text('play'), text('about')]).toEqual(['Play', 'Over']);
	});

	// Some tools for translators write a text that has no translation yet like this.
	it('are missing when they are empty', async () => {
		files.en = file({ play: 'Play', stop: '' });
		files.nl = file({ play: '', stop: '', about: '' });

		const { text } = await textsIn('nl');

		expect([text('play'), text('stop'), text('about')]).toEqual(['Play', 'stop', 'about']);
	});

	it.each([
		['has no texts yet', file({ play: '', about: '' })],
		['is empty', file({})]
	])('are in English when the file of the language %s', async (_what, content) => {
		files.nl = content;
		expect((await textsIn('nl')).language).toBe('en');

		files.en = content;
		expect((await textsIn('nl')).language).toBeUndefined();
	});

	it('are in the other language when the English ones are broken or missing', async () => {
		files.en = 'broken';
		const { text } = await textsIn('nl');
		expect([text('play'), text('about')]).toEqual(['Afspelen', 'about']);
		expect(failures()).toEqual(["messages/en.json can't be used"]);

		delete files.en;
		expect((await textsIn('nl')).text('play')).toBe('Afspelen');
		expect(failures()).toHaveLength(2);
	});

	it('are not asked for when the module has none', async () => {
		const texts = await textsIn('nl', []);

		expect(texts.text('play')).toBe('play');
		expect(texts.language).toBeUndefined();
		expect(fetch).not.toHaveBeenCalled();
		expect(consoleError).not.toHaveBeenCalled();
	});
});
