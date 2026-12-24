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
	| 'codec';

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

export interface StreamConfig {
	encoderId: string;
	bitrateKbps: number;
	sampleRate: number;
	channels: number;
	host: string;
	port: number;
	tls: boolean;
	mount: string;
	username: string | null;
	passwordRef: string;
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

export type SecretFallback = 'askAtStart' | 'localFile';

/** What the module needs from the host. The promises reject with the command's error. */
export interface EncodersHost {
	list(): Promise<SavedEncoder[]>;
	/** Rejects with an `EncoderError`. */
	save(encoder: SavedEncoder): Promise<unknown>;
	/** Stops the encoder, then removes its password, config and status. */
	remove(encoderId: string): Promise<unknown>;
	/**
	 * `password` is one the user entered for this run. The host stores it nowhere, and forgets it when
	 * the encoder stops. Rejects with an `EncoderError`: `{ kind: 'noPassword' }` when none is stored
	 * either, or when it can't use this one.
	 */
	start(config: StreamConfig, password?: string): Promise<unknown>;
	stop(encoderId: string): Promise<unknown>;
	/**
	 * Rejects with `{ kind: 'noKeychain' }` when the user has to pick a fallback first. When a
	 * locked keychain made the host keep the password in memory, it tells the user itself, and the
	 * promise resolves.
	 */
	storePassword(passwordRef: string, password: string): Promise<unknown>;
	chooseFallback(fallback: SecretFallback): Promise<unknown>;
	/**
	 * For a password that couldn't be stored: the host keeps it in memory until quit, removes the
	 * older copies of the password and tells the user. Rejects when it can't keep it either.
	 */
	keepPasswordInMemory(passwordRef: string, password: string): Promise<unknown>;
	/** Reactive: reading it in a template or `$derived` follows the store. */
	status(encoderId: string): EncoderStatus | undefined;
	/** The level of the master, which every encoder takes, linear per channel. Reactive. */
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
