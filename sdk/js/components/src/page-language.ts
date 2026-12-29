import {
	baseLocale,
	extractLocaleFromNavigator,
	overwriteGetLocale,
	toLocale
} from './paraglide/runtime.js';

// The page of a plugin can be in another language than Streamline, and so than the browser.
overwriteGetLocale(() => {
	const [pageLanguage] = document.documentElement.lang.split('-');
	const locale = pageLanguage ? toLocale(pageLanguage) : extractLocaleFromNavigator();
	return locale ?? baseLocale;
});
