import { captureAppKeys } from '../lib/key-capture';
import type { PageMessage } from './page-message';

export interface ModulePage {
	moduleId: string;
	/** The script of the module, from the page. */
	entry: string;
	/** The window around the frame that the page is in. */
	host: Window;
	importModule: (url: string) => Promise<unknown>;
}

/**
 * Loads a module in its page. What the host wants to have in place comes first: a listener that is
 * there before the module has run comes before those of the module, and it can't take it away.
 */
export async function openModulePage(page: ModulePage): Promise<void> {
	const { moduleId, entry, host, importModule } = page;
	// Not in a frame: then the page has the place of the app, and with it the rights of its window.
	// That is where a link leads that the user drags out of a module and drops on the app.
	if (host === window) return history.back();

	// Without an origin to name: the page can't know that of the app, and this is no secret.
	const tell = (event: PageMessage['event']) =>
		host.postMessage({ moduleId, event } satisfies PageMessage, '*');
	captureAppKeys();
	refuseFileDrags();
	window.addEventListener('focus', () => tell('used'));
	window.addEventListener('pointerdown', () => tell('used'), { capture: true });
	tell('opened');
	try {
		await importModule(new URL(entry, document.baseURI).href);
		tell('loaded');
	} catch (err) {
		console.error('the module does not load', err);
		tell('failed');
	}
}

/** A webview that nobody stops opens a file that is dropped on it, in the place of the app. */
function refuseFileDrags() {
	const refuse = (event: DragEvent) => {
		if (!event.dataTransfer?.types.includes('Files')) return;
		event.preventDefault();
		event.stopImmediatePropagation();
		event.dataTransfer.dropEffect = 'none';
	};
	for (const type of ['dragenter', 'dragover', 'drop'] as const) {
		window.addEventListener(type, refuse, { capture: true });
	}
}
