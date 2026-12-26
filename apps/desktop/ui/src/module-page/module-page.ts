import type { HostApi, Mount, MountSettings, SettingsHostApi } from '@streamline/components';
import { captureAppKeys } from '../lib/key-capture';
import { refuseOtherDrags } from '../lib/other-drags';
import { connectHostApi } from './host-api';
import type { PageMessage } from './page-message';
import { loadTexts } from './texts';

export interface ModulePage {
	/** What the page is for. The page of an error is for no module. */
	moduleId?: string;
	/** The script of the module, from the page. */
	entry?: string;
	/** Those that the module has a file with messages for, with a space in between. */
	languages?: string;
	/** The window around the frame that the page is in. */
	host: Window;
	importModule: (url: string) => Promise<{ mount?: Mount | MountSettings }>;
}

/**
 * Loads a module in its page and mounts it in `#module`. What the host wants to have in place comes first: a listener that is
 * there before the module has run comes before those of the module. This keeps the page in order for
 * a module that means well. It runs in the page of the module, so a hostile one can get around it,
 * and what has to hold against that one is in the host (ADR 0005).
 */
export async function openModulePage(page: ModulePage): Promise<void> {
	const { moduleId, entry, languages = '', host, importModule } = page;
	// Not in a frame: then the page has the place of the app, and with it the rights of its window.
	// That is where a link leads that the user drags out of a module and drops on the app.
	if (host === window) return history.back();
	if (!moduleId || !entry) return;

	// Without an origin to name: the page can't know that of the app, and this is no secret.
	const tell = (event: PageMessage['event'], ports: MessagePort[] = []) =>
		host.postMessage({ moduleId, event } satisfies PageMessage, '*', ports);
	keepTheDocument();
	captureAppKeys();
	refuseFileDrags();
	refuseOtherDrags();
	window.addEventListener('focus', () => tell('used'));
	window.addEventListener('pointerdown', () => tell('used'), { capture: true });
	window.addEventListener('keydown', (event) => {
		if (event.key !== 'Escape') return;
		// After the module, which may close a menu or a dialog of its own with it.
		setTimeout(() => {
			if (!event.defaultPrevented) tell('escaped');
		});
	});
	const { port1: port, port2: portOfHost } = new MessageChannel();
	const entryUrl = new URL(entry, document.baseURI).href;
	// It is one of the two: that of a window or of the settings dialog, as the script expects.
	const hostApi = connectHostApi<HostApi & SettingsHostApi>(port, (language) =>
		loadTexts(language, languages.split(' ').filter(Boolean), entryUrl)
	);
	tell('opened', [portOfHost]);
	try {
		const { mount } = await importModule(entryUrl);
		if (!mount) throw new Error(`${entry} doesn't export mount(element, hostApi)`);
		await mount(document.querySelector<HTMLElement>('#module')!, await hostApi);
		tell('loaded');
	} catch (err) {
		console.error('the module does not load', err);
		tell('failed');
	}
}

const refuseNewDocument = () => {
	throw new TypeError("a module can't replace its page: change what is in #module");
};

/** A new document takes every listener off the window. */
function keepTheDocument() {
	for (const name of ['open', 'write', 'writeln']) {
		Object.defineProperty(Document.prototype, name, {
			value: refuseNewDocument,
			writable: false,
			configurable: false
		});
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
