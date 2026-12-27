import type { HostApi, InterfaceName, KnownName, StateMessage, StateOf } from './host-api.js';
import type { AppInterfaces } from './interfaces.js';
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
 * A `hostApi` to test a window without Streamline. It tells a listener at once, so after a test
 * changes something only the page has to catch up.
 *
 * A command gives `null` until `answer` says otherwise, a question is cancelled and a dialog is
 * closed. There are no songs to drag, no meters and no covers.
 */
export function fakeHostApi({
	instanceId = 'window-1',
	language = 'en',
	messages = {},
	theme = {}
}: FakeHostApiOptions = {}): FakeHostApi {
	const states = new Map<string, State>();
	const subscriptions = new Set<Subscription>();
	const commands: SentCommand[] = [];
	const toasts: ModuleToast[] = [];
	const answers = new Map<string, (...payload: never[]) => unknown>();

	for (const [name, value] of Object.entries(theme)) {
		document.documentElement.style.setProperty(name, value);
	}
	document.documentElement.lang = !messages[language] && messages.en ? 'en' : language;

	const stateKey = (instance: string, interfaceName: string) =>
		JSON.stringify([instance, interfaceName]);

	function tell(change: Change) {
		for (const { interfaces, listener } of subscriptions) {
			if (interfaces.includes(change.interface)) listener(change);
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
			const sent = JSON.parse(JSON.stringify(payload)) as object;
			commands.push({ instance, interface: interfaceName, command, payload: sent });
			const answer = answers.get(`${interfaceName} ${command}`) as
				((payload: object) => unknown) | undefined;
			return answer?.(sent) ?? null;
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
				subscription.listener({ kind: 'snapshot', entries } as StateMessage);
				return () => void subscriptions.delete(subscription);
			}
		},
		showToast(toast) {
			toasts.push(toast);
			return () => {
				const place = toasts.indexOf(toast);
				if (place !== -1) toasts.splice(place, 1);
			};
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
		setState(instance, interfaceName: string, changes) {
			const key = stateKey(instance, interfaceName);
			const state = { ...states.get(key)?.state, ...(changes as object) };
			states.set(key, { instance, interface: interfaceName, state });
			tell({ kind: 'patch', instance, interface: interfaceName, changes: changes as object });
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
