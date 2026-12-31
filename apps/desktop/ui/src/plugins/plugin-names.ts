import { inLanguageOfApp } from '../lib/in-language';

/** For in a sentence. Each name is on its own, so one in Hebrew doesn't move the words around it. */
export const listOfNames = (names: Record<string, string>[]): string =>
	names.map((name) => `\u2068${inLanguageOfApp(name)}\u2069`).join(', ');
