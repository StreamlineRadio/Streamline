import { afterEach, describe, it, expect, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import { getLocale } from './paraglide/runtime.js';
import FolderField from './forms/FolderField.svelte';
import StatusBar from './StatusBar.svelte';

function browserLanguages(languages: string[]) {
	vi.spyOn(navigator, 'languages', 'get').mockReturnValue(languages);
}

describe('locale detection', () => {
	afterEach(() => {
		localStorage.clear();
		vi.restoreAllMocks();
	});

	it('uses English when the browser asks for nothing the app has', () => {
		browserLanguages(['ja-JP']);
		expect(getLocale()).toBe('en');
	});

	it('uses the browser language', () => {
		browserLanguages(['nl-NL', 'en']);
		expect(getLocale()).toBe('nl');
	});

	it('does not store the detected language', async () => {
		browserLanguages(['nl-NL']);
		vi.resetModules();
		(await import('./paraglide/runtime.js')).getLocale();
		expect(localStorage.getItem('PARAGLIDE_LOCALE')).toBeNull();
	});

	it('follows the system language again on every launch', async () => {
		browserLanguages(['nl-NL']);
		vi.resetModules();
		expect((await import('./paraglide/runtime.js')).getLocale()).toBe('nl');

		browserLanguages(['en-US']);
		vi.resetModules();
		expect((await import('./paraglide/runtime.js')).getLocale()).toBe('en');
	});

	it('renders component strings in the detected language', () => {
		browserLanguages(['nl-NL']);
		const { getByText } = render(FolderField, { label: 'L', value: '', pickFolder: vi.fn() });
		expect(getByText('(niets gekozen)')).toBeTruthy();
		expect(getByText('Bladeren')).toBeTruthy();
	});

	it('pluralizes the encoder count per language', async () => {
		browserLanguages(['nl-NL']);
		const { getByText, rerender } = render(StatusBar, {
			version: '1.2.3',
			encoderStatuses: [{ status: 'streaming' }]
		});
		expect(getByText('1 encoder actief')).toBeTruthy();
		await rerender({ encoderStatuses: [{ status: 'streaming' }, { status: 'streaming' }] });
		expect(getByText('2 encoders actief')).toBeTruthy();
	});
});
