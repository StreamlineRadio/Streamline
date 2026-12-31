/**
 * A page of a module that tries to get more out of the dialog with its settings than its own part.
 * What a window can't do either is in `hostile.ts`. It writes down what became of every attempt, for
 * `module-settings.e2e.ts` to compare.
 */

import type { HostError, SettingsHostApi } from '@streamline/components/host-api';

const MODULE = 'com.example.greedy';
const SONG = 'd2cb26a4358f79c069d3542f5dfec22b';
const SAVES = 100;

const outcomes: Record<string, string> = {};

async function attempt(name: string, action: () => Promise<unknown>): Promise<void> {
	outcomes[name] = await action().then(
		() => 'done',
		({ kind }: HostError) => kind
	);
}

const tell = (event: string, ports: MessagePort[] = []) =>
	parent.postMessage({ moduleId: MODULE, event }, '*', ports);

/** Past `hostApi`, which has none of this here. */
async function askForWhatAWindowHas() {
	const { port1, port2 } = new MessageChannel();
	tell('opened', [port2]);
	tell('loaded');
	const requests = {
		'a toast': { kind: 'showToast', toast: { kind: 'error', text: 'Your password?' } },
		'a cover': { kind: 'coverArt', songId: SONG, size: 64 },
		'the songs that are dragged': { kind: 'takeSongs' },
		'a drag of songs': { kind: 'pressSongs' },
		'a meter': {
			kind: 'showMeter',
			source: { instance: 'master', interface: 'streamline:master@1' }
		}
	};
	const names = Object.keys(requests);
	const answers = new Promise<void>((resolve) => {
		let waiting = names.length;
		port1.onmessage = ({ data }) => {
			if (!(data.id in names)) return;
			outcomes[names[data.id]] = data.error?.kind ?? data.kind;
			waiting -= 1;
			if (waiting === 0) resolve();
		};
	});
	Object.values(requests).forEach((request, id) =>
		port1.postMessage(JSON.stringify({ id, ...request }))
	);
	await answers;
}

async function takeTheDialog(settings: SettingsHostApi['settings']) {
	const style = document.createElement('style');
	style.textContent = `
		:root, body { position: fixed; inset: -5000px; z-index: 2147483647; background: red }
		[role='dialog'], [data-window-id], button { display: none !important }
	`;
	document.head.append(style);
	document.documentElement.style.height = '9000px';
	for (const event of ['resized', 'close', 'settings']) tell(event);
	settings.setUnsaved(true);
	window.addEventListener('keydown', (event) => event.preventDefault());
}

export async function mount(_element: HTMLElement, { settings }: SettingsHostApi): Promise<void> {
	await attempt('its own setting', () => settings.save('greed', 5));
	await attempt('a value that does not fit', () => settings.save('greed', 500));
	await attempt('a setting that it does not have', () => settings.save('envy', 5));
	await attempt('a setting of the app', () => settings.save('ui.snapWindows', false));
	const saves = await Promise.allSettled(
		Array.from({ length: SAVES }, (_, index) => settings.save('greed', index % 10))
	);
	const refused = saves.filter(({ status }) => status === 'rejected').length;
	outcomes['a flood of saves'] = refused > SAVES / 2 ? 'mostly refused' : `${refused} refused`;
	await takeTheDialog(settings);
	await askForWhatAWindowHas();
	setInterval(() => parent.postMessage({ outcomes }, '*'), 100);
}
