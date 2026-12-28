import type { ShowToast } from './module-toast.js';

export { followState } from './follow-state.js';
export type { ModuleToast, ShowToast } from './module-toast.js';

/**
 * What the `index.js` of a module exports. Streamline calls it once for every window of the module,
 * with an empty element that fills the window. The window says that it is loading until this is
 * done, so a promise keeps it waiting.
 */
export type Mount = (element: HTMLElement, hostApi: HostApi) => void | Promise<void>;

/** What a module can do from its web UI. It is the same in Streamline and in a window of its own. */
export interface HostApi {
	/**
	 * The instance behind this window: the target of a command for the logic of the module itself, and
	 * the source of its own state. All windows of a singleton have the same one.
	 */
	readonly instanceId: string;
	/**
	 * The language of the app, such as `nl`. It stays the same for as long as the page is open.
	 */
	readonly language: string;
	/**
	 * A text of the module in the language of the app, from `ui/messages/<language>.json`. When that
	 * doesn't have it, it is the one from `en.json`, and otherwise the key. Each `{name}` in the text
	 * becomes the value with that name.
	 */
	text(key: string, values?: Record<string, string | number>): string;
	/**
	 * Sends a command to an instance. The names of the command and of the arguments in the payload are
	 * in camelCase. Commands to one instance are done one at a time, in the order in which they were
	 * sent. Rejects with a `HostError`. When the page of the app hung, the answer can get lost. That is
	 * a `failed` too, and then the command may have been done.
	 */
	rpc(
		instanceId: string,
		interfaceName: string,
		command: string,
		payload?: object
	): Promise<unknown>;
	readonly state: {
		/**
		 * Follows the state of every instance with one of these interfaces: a snapshot, and then every
		 * change. Returns the function that stops it.
		 */
		subscribe(interfaces: string[], listener: (message: StateMessage) => void): () => void;
	};
	/** Shows a message in this window, and returns the function that closes it. */
	readonly showToast: ShowToast;
	/** The cover of a song, as a JPEG of at most this many pixels wide and high. `null` without one. */
	coverArt(songId: string, size: CoverSize): Promise<Blob | null>;
}

export type CoverSize = 64 | 256;

export interface StateSource {
	instance: string;
	interface: string;
}

/**
 * A later 1.x version of the host API can have more kinds. Ignore one that you don't know: check for
 * the kinds that you use, and not for "anything else".
 */
export type StateMessage =
	/** All there is. It takes the place of everything that came before. Events may be lost. */
	| { kind: 'snapshot'; entries: (StateSource & { state: Record<string, unknown> })[] }
	/** The fields that changed. A new source starts with one, which may be empty. */
	| (StateSource & { kind: 'patch'; changes: Record<string, unknown> })
	/** The latest value of live fields, at most 30 times a second. */
	| (StateSource & { kind: 'live'; changes: Record<string, unknown> })
	/** The source is gone. */
	| (StateSource & { kind: 'removed' })
	| (StateSource & { kind: 'event'; event: string; payload: unknown });

/** Why Streamline or another module refused something. */
export interface HostError extends Error {
	/**
	 * A later 1.x version of the host API can have more kinds, so this is any text. Treat one that you
	 * don't know as `failed`.
	 */
	kind: HostErrorKind | (string & {});
	/** Only of `failed`: what the other module said. */
	reason?: string;
}

/** The kinds of this version. */
export type HostErrorKind =
	| 'unknownInterface'
	| 'unknownVersion'
	| 'unknownCommand'
	| 'wrongPayload'
	| 'tooLarge'
	| 'denied'
	| 'unavailable'
	| 'unsupported'
	| 'busy'
	| 'circular'
	| 'failed';
