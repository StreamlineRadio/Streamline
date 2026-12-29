import type { HostApi } from '@streamline/components';

const ENGLISH = 'en';
const LARGEST_FILE = 1 << 20;

export interface Texts {
	text: HostApi['text'];
	/** What they are in, as far as that is known. A module without files has texts of its own. */
	language: string | undefined;
}

/**
 * Loads the texts of a module, from its file in `messages/` for the language of the app and the
 * English one for what that doesn't have. `languages` are those that it has a file for. A file that
 * can't be used counts as one that isn't there, so it never keeps the module from loading.
 */
export async function loadTexts(
	language: string,
	languages: string[],
	entryUrl: string
): Promise<Texts> {
	if (languages.length > 0 && !languages.includes(ENGLISH)) {
		console.error('messages/en.json is missing, for what the other languages do not have');
	}
	const load = async (candidate: string) => {
		if (!languages.includes(candidate)) return undefined;
		const name = `messages/${candidate}.json`;
		try {
			return await readFile(new URL(name, entryUrl).href);
		} catch (err) {
			console.error(`${name} can't be used`, err);
		}
	};
	const [own, english] = await Promise.all([
		load(language),
		language === ENGLISH ? undefined : load(ENGLISH)
	]);
	return {
		text: (key, values = {}) =>
			(own?.get(key) ?? english?.get(key) ?? key).replace(/\{([^{}]+)\}/g, (place, name) =>
				Object.hasOwn(values, name) ? String(values[name]) : place
			),
		language: own?.size ? language : english?.size ? ENGLISH : undefined
	};
}

/**
 * The texts in a file, by their key. Anything else in it is left out, so that is as good as missing.
 * So is an empty text: some tools for translators write that for one that has no translation yet.
 */
async function readFile(url: string): Promise<Map<string, string>> {
	const response = await fetch(url);
	if (!response.ok) throw new Error(`it doesn't load (${response.status})`);
	const file = await response.blob();
	if (file.size > LARGEST_FILE) throw new Error('it is larger than 1 MiB');
	const messages: unknown = JSON.parse(await file.text());
	if (typeof messages !== 'object' || messages === null || Array.isArray(messages)) {
		throw new Error('it has no object with a text for each key');
	}
	return new Map(Object.entries(messages).filter(([, text]) => typeof text === 'string' && text));
}
