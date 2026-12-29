import { clearMocks, mockConvertFileSrc, mockIPC } from '@tauri-apps/api/mocks';
import { screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

const { storeSubscribe } = vi.hoisted(() => ({ storeSubscribe: vi.fn() }));

vi.mock('./lib/bindings', () => ({
	commands: {
		appVersion: () => Promise.resolve('1.2.3'),
		audioHosts: () => Promise.resolve(['auto']),
		storeAck: () => Promise.resolve(null),
		storeSubscribe
	}
}));

let app: Record<string, unknown> | undefined;

async function launchWithSystemLanguages(languages: string[]) {
	vi.spyOn(navigator, 'languages', 'get').mockReturnValue(languages);
	document.body.innerHTML = '<div id="app"></div>';
	app = (await import('./main')).default;
}

/** Stops its timers too, which would go on without a page. */
async function unmountApp() {
	// The Svelte that mounted it. After `resetModules` it would be another one.
	const { unmount } = await import('svelte');
	if (app) await unmount(app);
	app = undefined;
}

describe('main', () => {
	afterEach(async () => {
		await unmountApp();
		clearMocks();
		history.replaceState(null, '', '/');
		delete window.popOut;
		localStorage.clear();
		document.body.innerHTML = '';
		document.documentElement.lang = '';
		document.documentElement.removeAttribute('data-linux');
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
		vi.resetModules();
	});

	// The first import of the app, which takes more than 5 s when the machine is busy.
	it('mounts the app in the system language', { timeout: 20_000 }, async () => {
		await launchWithSystemLanguages(['nl-NL']);

		expect(document.documentElement.lang).toBe('nl');
		expect(screen.getByText('0 encoders actief')).toBeInTheDocument();
	});

	it('shows the one module that a pop-out window is for, and nothing of the app', async () => {
		mockIPC(() => undefined);
		mockConvertFileSrc('linux');
		window.popOut = { windowId: 'jingles-1', moduleId: 'com.alice.jingles' };
		storeSubscribe.mockImplementation(async (onUpdate) => {
			const running = {
				instance: 'jingles-1',
				interface: 'streamline:module@1',
				state: { status: 'running', available: true, run: 1, instanceId: 'jingles-1' }
			};
			const snapshot = { kind: 'snapshot', epoch: 1, seq: 0, entries: [running] };
			onUpdate.onmessage({ messages: [snapshot], live: [] });
		});

		await launchWithSystemLanguages(['nl-NL']);

		expect((await screen.findByTitle<HTMLIFrameElement>('com.alice.jingles')).src).toBe(
			'streamline-module://localhost/com.alice.jingles/'
		);
		expect(window.modulePageStates()).toEqual({ 'jingles-1': 'alive' });
		expect(screen.queryByRole('menubar')).not.toBeInTheDocument();
		expect(document.querySelector('[data-resize-edge]')).toBeNull();
	});

	it('stays the app whatever its URL says', async () => {
		history.replaceState(null, '', '/?module=com.alice.jingles');

		await launchWithSystemLanguages(['en-US']);

		expect(screen.getByRole('menubar')).toBeInTheDocument();
		expect(screen.queryByTitle('com.alice.jingles')).not.toBeInTheDocument();
	});

	// app.css styles the scrollbars where this is set.
	it.each([
		['Linux', 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15', true],
		['Windows', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36', false],
		['macOS', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15', false]
	])('marks the page as one on Linux for %s only there', async (_system, userAgent, isMarked) => {
		vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue(userAgent);

		await launchWithSystemLanguages(['en-US']);

		expect(document.documentElement.hasAttribute('data-linux')).toBe(isMarked);
	});

	it('keeps the product name untranslated', async () => {
		await launchWithSystemLanguages(['nl-NL']);

		expect(screen.getByRole('heading', { name: 'Streamline' })).toHaveAttribute('translate', 'no');
	});

	it('falls back to English for a language the app does not have', async () => {
		await launchWithSystemLanguages(['ja-JP']);

		expect(document.documentElement.lang).toBe('en');
		expect(screen.getByText('0 encoders active')).toBeInTheDocument();
	});

	it('does not store the detected language', async () => {
		await launchWithSystemLanguages(['nl-NL']);

		expect(localStorage.getItem('PARAGLIDE_LOCALE')).toBeNull();
	});

	it('keeps Space and the F-keys from the page, except in a text field', async () => {
		await launchWithSystemLanguages(['en-US']);
		const searchField = document.createElement('input');
		searchField.type = 'search';
		document.body.append(searchField);
		searchField.focus();
		const press = (target: HTMLElement, code: string) =>
			!target.dispatchEvent(
				new KeyboardEvent('keydown', { code, bubbles: true, cancelable: true })
			);

		expect(press(document.body, 'Space')).toBe(true);
		expect(press(document.body, 'F5')).toBe(true);
		expect(press(searchField, 'Space')).toBe(false);
		expect(press(searchField, 'F5')).toBe(false);
	});

	it('refuses a link dropped on the window', async () => {
		await launchWithSystemLanguages(['en-US']);
		const drop = new MouseEvent('drop', { bubbles: true, cancelable: true });

		const dataTransfer = {
			types: ['text/plain', 'text/html', 'text/uri-list'],
			dropEffect: 'copy'
		};
		document.body.dispatchEvent(Object.assign(drop, { dataTransfer }));

		expect(drop.defaultPrevented).toBe(true);
	});

	it('passes files dragged over the window on to WebView2', async () => {
		const postMessage = vi.fn();
		vi.stubGlobal('chrome', { webview: { postMessage } });
		await launchWithSystemLanguages(['en-US']);
		const event = new MouseEvent('dragleave', { bubbles: true });

		document.body.dispatchEvent(Object.assign(event, { dataTransfer: { types: ['Files'] } }));

		expect(postMessage).toHaveBeenCalledExactlyOnceWith('{"fileDrag":"left"}');
	});
});
