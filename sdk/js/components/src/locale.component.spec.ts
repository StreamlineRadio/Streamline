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

	it('uses the browser language when nothing is stored', () => {
		browserLanguages(['nl-NL', 'en']);
		expect(getLocale()).toBe('nl');
	});

	it('prefers the stored language over the browser language', () => {
		browserLanguages(['nl-NL']);
		localStorage.setItem('PARAGLIDE_LOCALE', 'en');
		expect(getLocale()).toBe('en');
	});

	it('renders component strings in the detected language', () => {
		localStorage.setItem('PARAGLIDE_LOCALE', 'nl');
		const { getByText } = render(FolderField, { label: 'L', value: '', pickFolder: vi.fn() });
		expect(getByText('(niets gekozen)')).toBeTruthy();
		expect(getByText('Bladeren')).toBeTruthy();
	});

	it('pluralizes the encoder count per language', async () => {
		localStorage.setItem('PARAGLIDE_LOCALE', 'nl');
		const { getByText, rerender } = render(StatusBar, {
			version: '1.2.3',
			encoderStatuses: [{ status: 'streaming' }]
		});
		expect(getByText('1 encoder actief')).toBeTruthy();
		await rerender({ encoderStatuses: [{ status: 'streaming' }, { status: 'streaming' }] });
		expect(getByText('2 encoders actief')).toBeTruthy();
	});
});
