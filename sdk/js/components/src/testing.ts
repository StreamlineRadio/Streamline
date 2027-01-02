import type { HostApi, InterfaceName, KnownName, StateMessage, StateOf } from './host-api.js';
import { LIVE_FIELDS, type AppInterfaces } from './interfaces.js';
import type { ModuleToast } from './module-toast.js';

export interface FakeHostApiOptions {
	/** What `hostApi.instanceId` is. */
	instanceId?: string;
	/** The language of the app. */
	language?: string;
	/** The texts of the plugin by language, as its files in `messages/` have them. */
	messages?: Record<string, Record<string, string>>;
	/** The CSS variables that the theme puts on the page. */
	theme?: Record<`--${string}`, string>;
	/**
	 * The live fields of interfaces of plugins, such as `{ 'com.alice:playlist@1': ['position'] }`.
	 * Those of the app are known.
	 */
	liveFields?: Record<string, readonly string[]>;
}

/** A command that the window sent with `hostApi.rpc`, with its payload as it goes to Streamline. */
export interface SentCommand {
	instance: string;
	interface: string;
	command: string;
	payload: object;
}

type CommandsOf<Name> = Name extends keyof AppInterfaces
	? AppInterfaces[Name]['commands']
	: Record<string, (payload?: object) => unknown>;

type EventsOf<Name> = Name extends keyof AppInterfaces
	? AppInterfaces[Name]['events']
	: Record<string, unknown>;

/** `Extract` only tells TypeScript that it is a function. */
type CommandOf<Name, Command extends keyof CommandsOf<Name>> = Extract<
	CommandsOf<Name>[Command],
	(...payload: never[]) => unknown
>;

/** Streamline, as far as a window can tell, with what a test says in place of the app. */
export interface FakeHostApi {
	/** What the window gets. */
	readonly hostApi: HostApi;
	/** All commands that the window sent, the first one first. */
	readonly commands: readonly SentCommand[];
	/** The messages that `showToast` showed and that are still open. */
	readonly toasts: readonly ModuleToast[];
	/** What the window called itself last with `windowName`, and otherwise empty. */
	readonly windowName: string;
	/** What `engine.now()` gives: 0 until you set it. With `null` there is no engine, and it rejects. */
	engineFrame: number | null;
	/** Sets these fields of an instance, which is there from then on. */
	setState<Name extends InterfaceName>(
		instance: string,
		interfaceName: KnownName<Name>,
		changes: NoInfer<StateOf<Name>>
	): void;
	/** The instance is gone. */
	removeState<Name extends InterfaceName>(instance: string, interfaceName: KnownName<Name>): void;
	sendEvent<Name extends InterfaceName, Event extends string & keyof EventsOf<Name>>(
		instance: string,
		interfaceName: KnownName<Name>,
		event: Event,
		payload: NoInfer<EventsOf<Name>[Event]>
	): void;
	/** Says what a command gives from now on. It is refused when `answer` throws. */
	answer<Name extends InterfaceName, Command extends string & keyof CommandsOf<Name>>(
		interfaceName: KnownName<Name>,
		command: Command,
		answer: (
			...payload: Parameters<CommandOf<Name, Command>>
		) => ReturnType<CommandOf<Name, Command>>
	): void;
}

interface State {
	instance: string;
	interface: string;
	state: object;
}

interface Subscription {
	interfaces: readonly string[];
	listener: (message: StateMessage) => void;
}

type Change = Exclude<StateMessage, { kind: 'snapshot' }>;

/**
 * A `hostApi` to test a window without Streamline. As in the app, a listener gets copies, after the
 * call that caused them. So wait, with `await tick()` of Svelte for one, before you look.
 *
 * A command gives `null` until `answer` says otherwise, a question is cancelled and a dialog is
 * closed. There are no songs to drag, no meters and no covers, and no other windows that have a name.
 */
export function fakeHostApi({
	instanceId = 'window-1',
	language = 'en',
	messages = {},
	theme = {},
	liveFields = {}
}: FakeHostApiOptions = {}): FakeHostApi {
	const states = new Map<string, State>();
	const subscriptions = new Set<Subscription>();
	const commands: SentCommand[] = [];
	const toasts: ModuleToast[] = [];
	let windowName = '';
	let engineFrame: number | null = 0;
	const answers = new Map<string, (...payload: never[]) => unknown>();

	for (const [name, value] of Object.entries(theme)) {
		document.documentElement.style.setProperty(name, value);
	}
	document.documentElement.lang = !messages[language] && messages.en ? 'en' : language;

	const live = new Map(Object.entries({ ...liveFields, ...LIVE_FIELDS }));
	const stateKey = (instance: string, interfaceName: string) =>
		JSON.stringify([instance, interfaceName]);

	/** As through a port: a copy of it as it is now, which arrives later, in the order of sending. */
	function send(subscription: Subscription, message: StateMessage) {
		const copy = structuredClone(message);
		queueMicrotask(() => {
			if (subscriptions.has(subscription)) subscription.listener(copy);
		});
	}

	function tell(change: Change) {
		for (const subscription of subscriptions) {
			if (subscription.interfaces.includes(change.interface)) send(subscription, change);
		}
	}

	const hostApi: HostApi = {
		instanceId,
		language,
		text(key, values = {}) {
			const text = messages[language]?.[key] || messages.en?.[key] || key;
			return text.replace(/\{([^{}]+)\}/g, (place, name) =>
				Object.hasOwn(values, name) ? String(values[name]) : place
			);
		},
		// Only the caller knows which command it is, and so which types it has.
		rpc: (async (
			instance: string,
			interfaceName: string,
			command: string,
			payload: object = {}
		) => {
			// A port refuses what it can't copy, such as a `$state` proxy.
			const sent = JSON.parse(JSON.stringify(structuredClone(payload))) as object;
			commands.push({ instance, interface: interfaceName, command, payload: sent });
			const answer = answers.get(`${interfaceName} ${command}`) as
				((payload: object) => unknown) | undefined;
			return structuredClone(answer?.(sent) ?? null);
		}) as HostApi['rpc'],
		state: {
			subscribe(interfaces, listener) {
				const subscription: Subscription = {
					interfaces,
					listener: listener as (message: StateMessage) => void
				};
				subscriptions.add(subscription);
				const entries = [...states.values()].filter((entry) =>
					subscription.interfaces.includes(entry.interface)
				);
				send(subscription, { kind: 'snapshot', entries } as StateMessage);
				return () => void subscriptions.delete(subscription);
			}
		},
		engine: {
			async now() {
				if (engineFrame !== null) return engineFrame;
				const error = new Error('unavailable');
				throw Object.assign(error, { name: 'HostError', kind: 'unavailable' });
			}
		},
		showToast(toast) {
			toasts.push(toast);
			return () => {
				const place = toasts.indexOf(toast);
				if (place !== -1) toasts.splice(place, 1);
			};
		},
		windowName: {
			async set(name) {
				windowName = name;
			},
			async setFirstFree(names) {
				if (names.length === 0) return null;
				return (windowName = names[0]);
			}
		},
		ask: async () => false,
		openDialog: async () => undefined,
		dragSongs: () => () => {},
		takeSongs: () => () => {},
		showMeter: () => () => {},
		coverArt: async () => null
	};

	return {
		hostApi,
		commands,
		toasts,
		get windowName() {
			return windowName;
		},
		get engineFrame() {
			return engineFrame;
		},
		set engineFrame(frame) {
			engineFrame = frame;
		},
		setState(instance, interfaceName: string, changes) {
			const key = stateKey(instance, interfaceName);
			const before = states.get(key);
			const source = { instance, interface: interfaceName };
			const fields = Object.entries(structuredClone(changes) as object);
			const isLive = ([field]: [string, unknown]) => !!live.get(interfaceName)?.includes(field);
			const patched = fields.filter((field) => !isLive(field));
			const latest = fields.filter(isLive);
			const state = { ...before?.state, ...Object.fromEntries(fields) };
			states.set(key, { ...source, state });
			// A new instance starts with a patch, also an empty one.
			if (!before || patched.length > 0) {
				tell({ kind: 'patch', ...source, changes: Object.fromEntries(patched) });
			}
			if (latest.length > 0) {
				tell({ kind: 'live', ...source, changes: Object.fromEntries(latest) });
			}
		},
		removeState(instance, interfaceName: string) {
			states.delete(stateKey(instance, interfaceName));
			tell({ kind: 'removed', instance, interface: interfaceName });
		},
		sendEvent(instance, interfaceName: string, event, payload) {
			tell({ kind: 'event', instance, interface: interfaceName, event, payload } as Change);
		},
		answer(interfaceName: string, command, answer) {
			answers.set(`${interfaceName} ${command}`, answer);
		}
	};
}
