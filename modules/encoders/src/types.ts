// The shapes of the host's encoder commands and of `streamline:encoder@1`. The app's adapter
// implements `EncodersHost` with its generated bindings, so a change on the Rust side fails its
// type check.

export type EncoderRunState = 'connecting' | 'live' | 'reconnecting' | 'failed' | 'stopped';

export type EncoderFailure =
	| 'auth'
	| 'forbidden'
	| 'mountNotFound'
	| 'mountInUse'
	| 'serverFull'
	| 'network'
	| 'certificate'
	| 'tls'
	| 'protocol'
	| 'noPassword'
	| 'codec'
	| 'aacMissing'
	| 'aacBlocked'
	| 'aacFailed'
	| 'fileMissing'
	| 'fileNotWritable'
	| 'diskFull'
	| 'fileTooLarge'
	| 'fileFailed';

/** The counts are live values: they are missing until the first live batch of a run. */
export interface EncoderStatus {
	state: EncoderRunState;
	lastError: EncoderFailure | null;
	/** Whether the stream was live at any point since the encoder started. */
	hasBeenLive: boolean;
	bitrateKbps: number;
	bytes?: number;
	secondsEncoded?: number;
	listeners?: number | null;
	/** Input frames at 48 kHz. */
	dropoutsPcm?: number;
	/** Encoded bytes. */
	dropoutsNet?: number;
	bufferedSeconds?: number;
}

/** Where a password goes. The host sends a stored one only to the server it was saved for. */
export interface StreamServer {
	host: string;
	port: number;
	tls: boolean;
}

export interface StreamConfig extends StreamServer {
	encoderId: string;
	bitrateKbps: number;
	sampleRate: number;
	channels: number;
	/** The output that it hears, such as `out` of `bus:talk`. The master when it is left out. */
	input?: { node: string; port: string };
	mount: string;
	username: string | null;
	publicListing: boolean;
	streamName: string | null;
	description: string | null;
	genre: string | null;
	url: string | null;
}

export interface SavedEncoder extends StreamConfig {
	name: string;
}

export interface FieldError {
	kind: string;
	value?: unknown;
}

export interface InvalidField {
	field: string;
	error: FieldError;
}

export type EncoderError =
	| { kind: 'invalid'; fields: InvalidField[] }
	| { kind: 'noEngine' }
	| { kind: 'quitting' }
	| { kind: 'noPassword' }
	| { kind: 'tooMany'; max: number }
	| { kind: 'failed'; message: string };

/** The password a user enters at a start that found none. The host never stores it. */
export interface EnteredPassword {
	password: string;
	/** The server the user entered it for. The host sends it to no other one. */
	server: StreamServer;
	/** Keep it for this encoder until the app quits, or until the server refuses it. */
	remember: boolean;
}

export type SecretFallback = 'askAtStart' | 'localFile';

/** What the module needs from the host. The promises reject with the command's error. */
export interface EncodersHost {
	list(): Promise<SavedEncoder[]>;
	/** Rejects with an `EncoderError`. */
	save(encoder: SavedEncoder): Promise<unknown>;
	/** Stops the encoder, then removes its password, config and status. */
	remove(encoderId: string): Promise<unknown>;
	/**
	 * Starts the encoder as it is saved. Without `entered` the host uses the password it has stored
	 * for the server of the encoder. Resolves to whether the encoder started: it did not when it was
	 * stopped while the host waited on a locked keychain. Rejects with an `EncoderError`:
	 * `{ kind: 'noPassword' }` when there is none, or when it can't use this one.
	 */
	start(encoderId: string, entered?: EnteredPassword): Promise<boolean>;
	stop(encoderId: string): Promise<unknown>;
	/**
	 * Stores the password of the encoder for this server only. Rejects with `{ kind: 'noKeychain' }`
	 * when the user has to pick a fallback first. When a locked keychain made the host keep the
	 * password in memory, it tells the user itself, and the promise resolves.
	 */
	storePassword(encoderId: string, server: StreamServer, password: string): Promise<unknown>;
	/**
	 * The server the stored password of the encoder is for, or `null` when it has none. The host
	 * never gives the password itself.
	 */
	passwordServer(encoderId: string): Promise<StreamServer | null>;
	/**
	 * Asks the user, in a message of the system that no script can answer, whether the stored
	 * password may go to this server instead of the one it is for. Resolves to whether they said
	 * yes. Nothing moves then: the host holds the yes for 10 minutes, once, for this encoder and this
	 * server, and the password goes to the server when the encoder is saved with it. Resolves to yes
	 * at once, with nothing held, when this server already gets the password. Rejects when the host
	 * can't ask, or when the stored password changed while the question was open.
	 */
	usePasswordForServer(encoderId: string, server: StreamServer): Promise<boolean>;
	/**
	 * Drops the yes of `usePasswordForServer`: the server of the form changed, or the dialog was
	 * closed without a save. Only takes a yes away.
	 */
	cancelPasswordForServer(encoderId: string): Promise<unknown>;
	chooseFallback(fallback: SecretFallback): Promise<unknown>;
	/**
	 * For a password that couldn't be stored: the host keeps it in memory until quit, removes the
	 * older copies of the password and tells the user. Rejects when it can't keep it either.
	 */
	keepPasswordInMemory(encoderId: string, server: StreamServer, password: string): Promise<unknown>;
	/** Reactive: reading it in a template or `$derived` follows the store. */
	status(encoderId: string): EncoderStatus | undefined;
	/** The level of the master, linear per channel. Reactive. */
	masterLevel(): readonly [left: number, right: number];
}

export function hasKind(value: unknown): value is { kind: string } {
	return (
		typeof value === 'object' && value !== null && typeof Reflect.get(value, 'kind') === 'string'
	);
}

export function isEncoderError(value: unknown): value is EncoderError {
	return hasKind(value);
}
