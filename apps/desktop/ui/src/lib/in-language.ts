import { getLocale } from '../paraglide/runtime.js';

/** A text of a plugin, which has it by language and always in English. */
export const inLanguageOfApp = (text: Record<string, string>): string =>
	text[getLocale()] ?? text.en;
