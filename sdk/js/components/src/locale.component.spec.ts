import { afterEach, describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { Modal } from './index';
import { FolderField, StatusBar } from './internal';
import { getLocale } from './paraglide/runtime.js';

function browserLanguages(languages: string[]) {
	vi.spyOn(navigator, 'languages', 'get').mockReturnValue(languages);
}

describe('locale detection', () => {
	afterEach(() => {
		document.documentElement.removeAttribute('lang');
		vi.restoreAllMocks();
	});

	it.each([
		{ page: 'en', browser: 'nl-NL', locale: 'en' },
		{ page: 'nl', browser: 'en-US', locale: 'nl' },
		{ page: 'nl-BE', browser: 'en-US', locale: 'nl' },
		{ page: 'ja', browser: 'nl-NL', locale: 'en' }
	])('uses $locale on a page in $page, not the $browser of the browser', (languages) => {
		browserLanguages([languages.browser]);
		document.documentElement.lang = languages.page;
		expect(getLocale()).toBe(languages.locale);
	});

	it('uses the browser language on a page that does not say its own', () => {
		browserLanguages(['nl-NL', 'en']);
		expect(getLocale()).toBe('nl');
	});

	it('uses English when the browser asks for nothing the app has', () => {
		browserLanguages(['ja-JP']);
		expect(getLocale()).toBe('en');
	});

	it('does not store the detected language', () => {
		browserLanguages(['nl-NL']);
		getLocale();
		expect(localStorage).toHaveLength(0);
	});

	it('gives a plugin the texts in the language of its page', () => {
		browserLanguages(['nl-NL']);
		document.documentElement.lang = 'en';
		render(Modal, {
			title: 'Jingle',
			onClose: vi.fn(),
			children: createRawSnippet(() => ({ render: () => '<p>Which one?</p>' }))
		});
		expect(screen.getByRole('button', { name: 'Close' })).toBeInTheDocument();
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
