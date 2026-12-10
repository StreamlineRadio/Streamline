import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('./lib/bindings', () => ({
	commands: { appVersion: () => Promise.resolve('1.2.3') }
}));

describe('main', () => {
	afterEach(() => {
		localStorage.clear();
		document.body.innerHTML = '';
		document.documentElement.lang = '';
		vi.resetModules();
	});

	it('mounts the app in the language the user chose', async () => {
		localStorage.setItem('PARAGLIDE_LOCALE', 'nl');
		document.body.innerHTML = '<div id="app"></div>';

		await import('./main');

		expect(document.documentElement.lang).toBe('nl');
		expect(document.querySelector('h1')).toHaveTextContent('Streamline');
	});

	it('falls back to English', async () => {
		document.body.innerHTML = '<div id="app"></div>';

		await import('./main');

		expect(document.documentElement.lang).toBe('en');
	});
});
