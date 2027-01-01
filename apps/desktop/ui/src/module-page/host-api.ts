import type {
	DialogHostApi,
	HostApi,
	HostError,
	HostErrorKind,
	SettingsHostApi,
	SettingValues,
	SongDrag,
	StateMessage,
	StateSource
} from '@streamline/components';
import type { CommandError, StoreUpdate } from '../lib/bindings';
import { isTextField } from '../lib/key-capture';
import type { Theme } from '../lib/theme';
import { Meters } from './meters';
import { writeRequest, type HostMessage, type PageQuestion } from './port-messages';
import { dragSongsOut } from './song-drags';
import type { Texts } from './texts';

type Connected = Extract<HostMessage, { kind: 'connected' }>;

interface Asked {
	resolve: (value: unknown) => void;
	reject: (error: Error) => void;
}

/**
 * The `hostApi` of a module, once the window around its page has answered on the port and the texts
 * are there. By then the page has the theme and the language as well. That window knows whether the
 * page is in a dialog and in which one, and then it is the one for that.
 */
export function connectHostApi<Api extends HostApi | SettingsHostApi | DialogHostApi = HostApi>(
	port: MessagePort,
	loadTexts: (language: string) => Promise<Texts>
): Promise<Api> {
	let lastId = 0;
	const asked = new Map<number, Asked>();
	const listeners = new Map<number, (message: StateMessage) => void>();
	const songTakers = new Set<(drag: SongDrag) => void>();
	const settingsListeners = new Set<(values: SettingValues) => void>();
	let settingValues: SettingValues = {};
	/** Those that the dialog hasn't answered yet. */
	const openSaves = new Set<Promise<unknown>>();

	function send(id: number, question: PageQuestion) {
		const request = writeRequest({ id, ...question });
		if (request === undefined) throw hostError({ kind: 'tooLarge' });
		port.postMessage(request);
	}

	const meters = new Meters(send);

	const ask = (question: PageQuestion) =>
		new Promise<unknown>((resolve, reject) => {
			const id = ++lastId;
			send(id, question);
			asked.set(id, { resolve, reject });
		});

	/** The answer to a question that is still open. */
	function take(id: number): Asked | undefined {
		const waiting = asked.get(id);
		asked.delete(id);
		return waiting;
	}

	function update(id: number, storeUpdate: StoreUpdate) {
		for (const message of stateMessages(storeUpdate)) {
			try {
				// Looked up each time: the module can stop halfway.
				listeners.get(id)?.(message);
			} catch (err) {
				console.error('a listener of hostApi.state threw', err);
			}
		}
		if (listeners.has(id)) send(id, { kind: 'acknowledge' });
	}

	function tellOfSongs(drag: SongDrag) {
		for (const listener of songTakers) {
			try {
				listener(drag);
			} catch (err) {
				console.error('a listener of hostApi.takeSongs threw', err);
			}
		}
	}

	function tellOfSettings(listener: (values: SettingValues) => void) {
		try {
			listener(settingValues);
		} catch (err) {
			console.error('a listener of hostApi.settings threw', err);
		}
	}

	const setUnsaved = (unsaved: boolean) => send(++lastId, { kind: 'setUnsaved', unsaved });

	const inEveryPage = (
		own: Pick<HostApi, 'instanceId' | 'language' | 'text'>
	): Omit<DialogHostApi, 'dialog'> => ({
		...own,
		// Only the caller knows which command it is, and so which types it has.
		rpc: ((target: string, interfaceName: string, command: string, payload: object = {}) =>
			ask({
				kind: 'rpc',
				instanceId: target,
				interface: interfaceName,
				command,
				payload
			})) as HostApi['rpc'],
		state: {
			subscribe(interfaces, listener) {
				const id = ++lastId;
				send(id, { kind: 'subscribe', interfaces: [...interfaces] });
				listeners.set(id, listener as (message: StateMessage) => void);
				return () => {
					if (listeners.delete(id)) send(id, { kind: 'unsubscribe' });
				};
			}
		}
	});

	const inSettings: Pick<SettingsHostApi, 'settings'> = {
		settings: {
			follow(listener) {
				settingsListeners.add(listener);
				tellOfSettings(listener);
				return () => settingsListeners.delete(listener);
			},
			async save(key, value) {
				const save = ask({ kind: 'saveSetting', key, value });
				openSaves.add(save);
				await save.finally(() => openSaves.delete(save));
			},
			setUnsaved
		}
	};

	const inDialog = (value: unknown): Pick<DialogHostApi, 'dialog'> => ({
		dialog: {
			value,
			setUnsaved,
			close: (answer) => send(++lastId, { kind: 'closeDialog', answer })
		}
	});

	const inWindow: Omit<HostApi, keyof DialogHostApi> = {
		showToast(toast) {
			const id = ++lastId;
			send(id, { kind: 'showToast', toast });
			return () => send(id, { kind: 'closeToast' });
		},
		ask: async (question) => (await askInDialog({ kind: 'ask', question })) === true,
		openDialog: (dialog) => askInDialog({ kind: 'openDialog', dialog }),
		dragSongs: (element, songsAt) =>
			dragSongsOut(element, songsAt, { ask, tell: (question) => send(++lastId, question) }),
		takeSongs(listener) {
			songTakers.add(listener);
			if (songTakers.size === 1) {
				ask({ kind: 'takeSongs' }).catch((err) =>
					console.error('hostApi.takeSongs was refused', err)
				);
			}
			return () => {
				if (songTakers.delete(listener) && songTakers.size === 0) {
					send(++lastId, { kind: 'stopTakingSongs' });
				}
			};
		},
		showMeter: (element, source) => meters.show(++lastId, element, source),
		async coverArt(songId, size) {
			const jpeg = (await ask({ kind: 'coverArt', songId, size })) as ArrayBuffer | null;
			return jpeg && new Blob([jpeg], { type: 'image/jpeg' });
		}
	};

	/** The dialog around the page hears nothing of a key in it. */
	function passEscapeOn() {
		window.addEventListener('keydown', (event) => {
			if (event.key !== 'Escape') return;
			// After the module, which may close a menu or a dialog of its own with it.
			setTimeout(() => {
				if (!event.defaultPrevented) send(++lastId, { kind: 'escape' });
			});
		});
	}

	/**
	 * A field tells its change once the user leaves it, and the module may take a moment for it. It
	 * can do more once it has the answer to a save, such as saying that nothing is unsaved any more.
	 */
	async function finishEntry() {
		if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
		do {
			await Promise.allSettled(openSaves);
			await new Promise((resolve) => setTimeout(resolve));
		} while (openSaves.size > 0);
		send(++lastId, { kind: 'readyToSave' });
	}

	/** WebKitGTK takes the focus off a control once another page gets it, and this one gets it back. */
	function askInDialog(request: PageQuestion) {
		const opener = document.activeElement;
		const giveBack = () => {
			if (document.activeElement === document.body && opener instanceof HTMLElement) opener.focus();
		};
		window.addEventListener('focus', giveBack, { once: true });
		return ask(request);
	}

	/**
	 * The dialog gives the page the focus, but not a control in it. WebKitGTK lets a page do that only
	 * once the user has done something in it, so there the first key does it.
	 */
	function giveKeyboardToControl() {
		const giveIt = () => {
			if (document.activeElement !== document.body) return undefined;
			const control =
				document.querySelector<HTMLElement>('[autofocus]') ??
				document.querySelector<HTMLElement>('input, select, textarea, button');
			control?.focus();
			return control;
		};
		window.addEventListener('focus', giveIt);
		window.addEventListener('keydown', (event) => {
			if (event.key === 'Tab' || event.key === 'Escape') return;
			const control = giveIt();
			// It would press a button that didn't show the focus yet. Space never does (`captureAppKeys`).
			if (event.key === 'Enter' && control && !isTextField(control)) event.preventDefault();
		});
	}

	async function connect(connected: Connected): Promise<Api> {
		const { instanceId, language, theme, settings, dialog } = connected;
		applyTheme(theme);
		if (settings) settingValues = settings;
		if (settings || dialog) passEscapeOn();
		if (dialog) giveKeyboardToControl();
		const texts = await loadTexts(language);
		if (texts.language) document.documentElement.lang = texts.language;
		const own = inEveryPage({ instanceId, language, text: texts.text });
		const ofPlace = settings ? inSettings : dialog ? inDialog(dialog.value) : inWindow;
		return { ...own, ...ofPlace } as Api;
	}

	return new Promise((connected) => {
		port.onmessage = ({ data }: MessageEvent<HostMessage>) => {
			switch (data.kind) {
				case 'connected':
					connected(connect(data));
					break;
				case 'themed':
					applyTheme(data.theme);
					break;
				case 'answered':
					take(data.id)?.resolve(data.value);
					break;
				case 'refused':
					if (listeners.delete(data.id)) {
						console.error('hostApi.state.subscribe was refused', hostError(data.error));
					} else if (meters.forget(data.id)) {
						console.error('hostApi.showMeter was refused', hostError(data.error));
					} else {
						take(data.id)?.reject(hostError(data.error));
					}
					break;
				case 'updated':
					update(data.id, data.update);
					break;
				case 'songsDragged':
					tellOfSongs(data.drag);
					break;
				case 'settingsChanged':
					settingValues = data.values;
					settingsListeners.forEach(tellOfSettings);
					break;
				case 'saving':
					void finishEntry();
			}
		};
	});
}

/** On the element itself, so a stylesheet of the module with the same names doesn't hide the theme. */
function applyTheme(theme: Theme) {
	for (const [name, value] of Object.entries(theme)) {
		document.documentElement.style.setProperty(name, value);
	}
}

function hostError(error: CommandError): HostError {
	const name = 'HostError';
	if (error.kind === 'failed') {
		const { kind, reason } = error;
		return Object.assign(new Error(reason), { name, kind, reason });
	}
	const message = error.kind === 'wrongPayload' ? error.problem : error.kind;
	// `HostError` takes any text. This keeps the kinds of the host and those in the types the same.
	const kind = error.kind satisfies HostErrorKind;
	return Object.assign(new Error(message), { name, kind });
}

/** The update for a module: without the numbers that the host checks the order by. */
function stateMessages({ messages, live }: StoreUpdate): StateMessage[] {
	return [...messages.map(stateMessage), ...liveMessages(live)];
}

function stateMessage(message: StoreUpdate['messages'][number]): StateMessage {
	if (message.kind === 'snapshot') return { kind: 'snapshot', entries: message.entries };
	const source: StateSource = { instance: message.instance, interface: message.interface };
	switch (message.kind) {
		case 'patch':
			return { kind: 'patch', ...source, changes: message.changes };
		case 'removed':
			return { kind: 'removed', ...source };
		case 'event':
			return { kind: 'event', ...source, event: message.event, payload: message.payload };
	}
}

/** One message for all live fields of a source. */
function liveMessages(live: StoreUpdate['live']): StateMessage[] {
	const bySource = new Map<string, Extract<StateMessage, { kind: 'live' }>>();
	for (const { instance, interface: interfaceName, field, value } of live) {
		const key = JSON.stringify([instance, interfaceName]);
		const message = bySource.get(key);
		if (message) message.changes[field] = value;
		else {
			const changes = { [field]: value };
			bySource.set(key, { kind: 'live', instance, interface: interfaceName, changes });
		}
	}
	return [...bySource.values()];
}
