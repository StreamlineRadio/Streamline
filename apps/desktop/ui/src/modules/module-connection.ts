import type { SettingValues, ShowToast } from '@streamline/components';
import { Channel, convertFileSrc } from '@tauri-apps/api/core';
import { commands, type CommandError, type Json, type StoreUpdate } from '../lib/bindings';
import type { HostStore } from '../lib/store.svelte';
import { follows, type StorePosition } from '../lib/store-mirror';
import { onThemeChange, readTheme } from '../lib/theme';
import type { MeterCanvas } from '../meters/meter-canvas';
import { readRequest, type HostMessage, type PageRequest } from '../module-page/port-messages';
import { getLocale } from '../paraglide/runtime.js';
import type { PageInDialog, PageOfDialog } from '../windows/page-in-dialog';
import type { PageSettings } from '../windows/window-settings';
import type { PageDialogs } from './page-dialogs.svelte';
import { PageMeters } from './page-meters';
import { PageSongDrags } from './page-song-drags';

interface AnyModuleHost {
	/** The host knows by this who asks. The page never says it, so it can't pass for another one. */
	windowId: string;
	instanceId: string;
	store: HostStore;
	/** Of the page. Not there yet when the connection is made. */
	frame: () => HTMLIFrameElement | undefined;
}

interface HostOfWindow extends AnyModuleHost {
	settings?: undefined;
	dialog?: undefined;
	showToast: ShowToast;
	/** Those that the page opens. */
	dialogs: PageDialogs;
	/** The one of the window of the system that the page is in. */
	meterCanvas: MeterCanvas;
}

/** A page in a dialog has nothing to show around it. */
interface HostOfSettings extends AnyModuleHost {
	settings: PageSettings;
	dialog?: undefined;
}

/** For a dialog that the module opened. */
interface HostOfDialog extends AnyModuleHost {
	settings?: undefined;
	dialog: PageOfDialog;
}

export type ModuleHost = HostOfWindow | HostOfSettings | HostOfDialog;

/** Commands without an answer. The logic of a module has the same limit. */
const MOST_COMMANDS = 16;
const MOST_COVERS = 200;
const MOST_SUBSCRIPTIONS = 16;
const MOST_TOASTS = 20;
const LONGEST_TOAST = 1000;
const MOST_SETTING_SAVES = 16;

type RequestOf<Kind extends PageRequest['kind']> = Extract<PageRequest, { kind: Kind }>;

/** Sends to the page that asked, which can be gone by then. */
type Tell = (message: HostMessage) => void;

/**
 * The host's end of `hostApi`, for one run of a module in one window. A module can open its page
 * again and send whatever it wants, so what it has here is limited, whichever page asked for it.
 */
export class ModuleConnection {
	readonly #host: ModuleHost;
	readonly #stopFollowing: (() => void)[];
	#port: MessagePort | undefined;
	/** By the id of the request, and for the meters by the interface. */
	readonly #subscriptions = new Map<number | string, StateSubscription>();
	/** Also those that the host still has to hear the end of. */
	#subscriptionCount = 0;
	/** By the id of the request, oldest first. Also those that closed by themselves. */
	readonly #toasts = new Map<number, { lasting: boolean; close: () => void }>();
	/** Those of a window. */
	readonly #songDrags?: PageSongDrags;
	readonly #meters?: PageMeters;
	readonly #dialogs?: PageDialogs;
	readonly #commands = new RequestQueue<RequestOf<'rpc'>>(
		MOST_COMMANDS,
		({ instanceId }) => instanceId,
		(request) => this.#sendCommand(request)
	);
	readonly #covers = new RequestQueue<RequestOf<'coverArt'>>(MOST_COVERS, () => '', sendCover);
	readonly #settingSaves = new RequestQueue<RequestOf<'saveSetting'>>(
		MOST_SETTING_SAVES,
		() => '',
		async ({ key, value }) => {
			await this.#host.settings?.save(key, value);
			return null;
		}
	);

	constructor(host: ModuleHost) {
		this.#host = host;
		if (!host.settings && !host.dialog) {
			this.#dialogs = host.dialogs;
			this.#songDrags = new PageSongDrags(host);
			this.#meters = new PageMeters({
				meterCanvas: host.meterCanvas,
				frame: host.frame,
				follow: (interfaceName, onUpdate, onRefused) =>
					this.#followForMeters(interfaceName, onUpdate, onRefused)
			});
		}
		this.#stopFollowing = [
			host.store.onConnect(() => {
				for (const subscription of this.#subscriptions.values()) subscription.start();
			}),
			onThemeChange((theme) =>
				this.#port?.postMessage({ kind: 'themed', theme } satisfies HostMessage)
			)
		];
	}

	/** Answers the page that just opened. What the one before it had here ends. */
	open(port: MessagePort) {
		this.#end();
		this.#port = port;
		const tell: Tell = (message) => port.postMessage(message);
		port.onmessage = ({ data }) => {
			const request = readRequest(data);
			if (request) this.#take(request, tell);
		};
		const { instanceId, settings, dialog } = this.#host;
		tell({
			kind: 'connected',
			instanceId,
			language: getLocale(),
			theme: readTheme(),
			settings: settings?.values,
			dialog: dialog && { value: dialog.value }
		});
	}

	/** Tells the page in the settings dialog of a change. */
	showSettings(values: SettingValues) {
		this.#port?.postMessage({ kind: 'settingsChanged', values } satisfies HostMessage);
	}

	/** The page says that the user presses or lets go in it. */
	hear(what: 'pressed' | 'letGo') {
		this.#songDrags?.hear(what);
	}

	/** What the user set last in the settings dialog may still wait, and nobody would save it later. */
	close() {
		for (const stop of this.#stopFollowing) stop();
		for (const { key, value } of this.#settingSaves.takeWaiting()) {
			// The dialog says what went wrong, and logs it.
			this.#host.settings?.save(key, value).catch(() => {});
		}
		this.#end();
	}

	#end() {
		this.#port?.close();
		this.#commands.takeWaiting();
		this.#covers.takeWaiting();
		(this.#host.settings ?? this.#host.dialog)?.setUnsaved(false);
		this.#dialogs?.end();
		this.#songDrags?.end();
		this.#meters?.end();
		for (const id of [...this.#subscriptions.keys()]) this.#unsubscribe(id);
		for (const id of [...this.#toasts.keys()]) this.#closeToast(id);
	}

	#take(request: PageRequest, tell: Tell) {
		switch (request.kind) {
			case 'rpc':
				return this.#commands.add(request, tell);
			case 'subscribe':
				return this.#subscribe(request, tell);
			case 'acknowledge':
				return this.#subscriptions.get(request.id)?.acknowledge();
			case 'unsubscribe':
				return this.#unsubscribe(request.id);
		}
		const host = this.#host;
		if (host.settings) this.#takeInSettings(request, host.settings, tell);
		else if (host.dialog) takeInDialog(request, host.dialog, tell);
		else this.#takeInWindow(request, host, tell);
	}

	#takeInSettings(request: PageRequest, settings: PageSettings, tell: Tell) {
		if (request.kind === 'saveSetting') this.#settingSaves.add(request, tell);
		else takeInAnyDialog(request, settings, tell);
	}

	#takeInWindow(request: PageRequest, host: HostOfWindow, tell: Tell) {
		switch (request.kind) {
			case 'coverArt':
				return this.#covers.add(request, tell);
			case 'showToast':
				return this.#showToast(request, host.showToast);
			case 'closeToast':
				return this.#closeToast(request.id);
			case 'showMeter':
			case 'moveMeter':
			case 'hideMeter':
				return this.#meters?.take(request, tell);
			case 'ask':
			case 'openDialog':
				return host.dialogs.take(request, tell);
			case 'saveSetting':
			case 'closeDialog':
			case 'setUnsaved':
			case 'escape':
				return refuseHere(request, tell);
			default:
				return this.#songDrags?.take(request, tell);
		}
	}

	#sendCommand({ instanceId, interface: interfaceName, command, payload }: RequestOf<'rpc'>) {
		const { windowId } = this.#host;
		return commands.moduleRpc(windowId, instanceId, interfaceName, command, payload as Json);
	}

	#subscribe({ id, interfaces }: RequestOf<'subscribe'>, tell: Tell) {
		this.#follow(
			id,
			interfaces,
			(update) => tell({ kind: 'updated', id, update }),
			(error) => tell({ kind: 'refused', id, error })
		);
	}

	/** With the same limits and permissions as what the module follows itself. */
	#followForMeters(
		interfaceName: string,
		onUpdate: (update: StoreUpdate) => void,
		onRefused: (error: CommandError) => void
	) {
		const takeUpdate = (update: StoreUpdate) => {
			onUpdate(update);
			this.#subscriptions.get(interfaceName)?.acknowledge();
		};
		this.#follow(interfaceName, [interfaceName], takeUpdate, onRefused);
		return () => void this.#unsubscribe(interfaceName);
	}

	#follow(
		id: number | string,
		interfaces: string[],
		onUpdate: (update: StoreUpdate) => void,
		onRefused: (error: CommandError) => void
	) {
		if (this.#subscriptions.has(id)) return;
		if (this.#subscriptionCount >= MOST_SUBSCRIPTIONS) return onRefused({ kind: 'busy' });
		this.#subscriptionCount++;
		const subscription = new StateSubscription(
			this.#host.windowId,
			interfaces,
			onUpdate,
			(error) => {
				onRefused(error);
				this.#unsubscribe(id);
			}
		);
		this.#subscriptions.set(id, subscription);
		subscription.start();
	}

	async #unsubscribe(id: number | string) {
		const subscription = this.#subscriptions.get(id);
		if (!subscription) return;
		this.#subscriptions.delete(id);
		await subscription.stop();
		this.#subscriptionCount--;
	}

	#showToast({ id, toast }: RequestOf<'showToast'>, showToast: ShowToast) {
		this.#closeToast(id);
		if (this.#toasts.size >= MOST_TOASTS) {
			const open = [...this.#toasts];
			const [oldestId] = open.find(([, { lasting }]) => !lasting) ?? open[0];
			this.#closeToast(oldestId);
		}
		const { kind, text, lasting = false } = toast;
		const close = showToast({ kind, text: text.slice(0, LONGEST_TOAST), lasting });
		this.#toasts.set(id, { lasting, close });
	}

	#closeToast(id: number) {
		this.#toasts.get(id)?.close();
		this.#toasts.delete(id);
	}
}

/**
 * Answers requests one at a time per target, in the order in which they came. Two commands that the
 * webview sends at once can arrive in either order.
 */
class RequestQueue<Request extends PageRequest> {
	readonly #most: number;
	readonly #targetOf: (request: Request) => string;
	readonly #answerTo: (request: Request) => Promise<unknown>;
	#waiting: { request: Request; tell: Tell; isSent: boolean }[] = [];

	constructor(
		most: number,
		targetOf: (request: Request) => string,
		answerTo: (request: Request) => Promise<unknown>
	) {
		this.#most = most;
		this.#targetOf = targetOf;
		this.#answerTo = answerTo;
	}

	add(request: Request, tell: Tell) {
		if (this.#waiting.length >= this.#most) {
			return tell({ kind: 'refused', id: request.id, error: { kind: 'busy' } });
		}
		this.#waiting.push({ request, tell, isSent: false });
		void this.#sendNext(this.#targetOf(request));
	}

	/** The requests that are not sent yet, which it forgets. */
	takeWaiting(): Request[] {
		const waiting = this.#waiting.filter(({ isSent }) => !isSent);
		this.#waiting = this.#waiting.filter(({ isSent }) => isSent);
		return waiting.map(({ request }) => request);
	}

	async #sendNext(target: string) {
		const next = this.#waiting.find(({ request }) => this.#targetOf(request) === target);
		if (!next || next.isSent) return;
		next.isSent = true;
		const { request, tell } = next;
		try {
			tell({ kind: 'answered', id: request.id, value: await this.#answerTo(request) });
		} catch (err) {
			tell({ kind: 'refused', id: request.id, error: asCommandError(err) });
		}
		this.#waiting = this.#waiting.filter((waiting) => waiting !== next);
		void this.#sendNext(target);
	}
}

/** `hostApi` doesn't have it for a page in this place, so only one that goes around that asks. */
const refuseHere = ({ id }: PageRequest, tell: Tell) =>
	tell({ kind: 'refused', id, error: { kind: 'unsupported' } });

function takeInAnyDialog(request: PageRequest, dialog: PageInDialog, tell: Tell) {
	if (request.kind === 'setUnsaved') dialog.setUnsaved(request.unsaved);
	else if (request.kind === 'escape') dialog.close();
	else refuseHere(request, tell);
}

function takeInDialog(request: PageRequest, dialog: PageOfDialog, tell: Tell) {
	if (request.kind === 'closeDialog') dialog.answer(request.answer);
	else takeInAnyDialog(request, dialog, tell);
}

/** The numbers of the subscriptions of all modules in this page. */
let lastSubscription = 0;

/** State that a module follows, over a channel from the host. Each start begins with a snapshot. */
class StateSubscription {
	readonly #number = ++lastSubscription;
	readonly #windowId: string;
	readonly #interfaces: string[];
	readonly #onUpdate: (update: StoreUpdate) => void;
	readonly #onRefused: (error: CommandError) => void;
	/** That of the last start. What still comes over an older one is not for the page. */
	#channel: Channel<StoreUpdate> | undefined;
	#position: StorePosition | undefined;
	#isUnacknowledged = false;
	/** One call at a time, so the host has the last start or stop last. */
	#lastCall: Promise<unknown> = Promise.resolve();

	constructor(
		windowId: string,
		interfaces: string[],
		onUpdate: (update: StoreUpdate) => void,
		onRefused: (error: CommandError) => void
	) {
		this.#windowId = windowId;
		this.#interfaces = interfaces;
		this.#onUpdate = onUpdate;
		this.#onRefused = onRefused;
	}

	/** Also starts over, after a gap or when the host ended it. */
	start() {
		const channel = new Channel<StoreUpdate>();
		channel.onmessage = (update) => {
			if (channel !== this.#channel) return;
			for (const message of update.messages) {
				if (!follows(message, this.#position)) return this.start();
				this.#position = { epoch: message.epoch, seq: message.seq };
			}
			this.#isUnacknowledged = true;
			this.#onUpdate(update);
		};
		this.#channel = channel;
		this.#position = undefined;
		this.#isUnacknowledged = false;
		this.#lastCall = this.#lastCall.then(async () => {
			if (channel !== this.#channel) return;
			try {
				await commands.moduleSubscribe(this.#windowId, this.#number, this.#interfaces, channel);
			} catch (err) {
				if (channel === this.#channel) this.#onRefused(asCommandError(err));
			}
		});
	}

	/** Asks the host for the next update, at most once for each. */
	acknowledge() {
		if (!this.#isUnacknowledged) return;
		this.#isUnacknowledged = false;
		commands
			.moduleAck(this.#number)
			.catch((err) => console.warn('the state of a module stopped', err));
	}

	/** Resolves once the host has heard it. */
	stop(): Promise<unknown> {
		this.#channel = undefined;
		this.#lastCall = this.#lastCall
			.then(() => commands.moduleUnsubscribe(this.#number))
			.catch((err) => console.warn('the state of a module does not stop', err));
		return this.#lastCall;
	}
}

/** The page of a module can't read this address itself. It has no origin (ADR 0005). */
async function sendCover({ songId, size }: RequestOf<'coverArt'>): Promise<ArrayBuffer | null> {
	const media = convertFileSrc('', 'streamline-media');
	const response = await fetch(`${media}art/${encodeURIComponent(songId)}?size=${size}`);
	if (response.status === 404) return null;
	if (!response.ok) throw new Error(`the cover can't be read (${response.status})`);
	return response.arrayBuffer();
}

/** Tauri itself refuses what it can't read with a text. Only a cover gives an `Error`. */
function asCommandError(err: unknown): CommandError {
	if (err instanceof Error) return { kind: 'failed', reason: err.message };
	if (typeof err === 'string') return { kind: 'wrongPayload', problem: err };
	return err as CommandError;
}
