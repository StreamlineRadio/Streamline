import { m } from './paraglide/messages.js';

/** The store interface the host publishes the output of each window in, under the id of the window. */
export const LOCAL_OUTPUT_INTERFACE = 'streamline:local-output@1';

/** The store interface the host keeps the devices of the audio host in, while they come and go. */
export const AUDIO_DEVICES_INTERFACE = 'streamline:audio-devices@1';

/**
 * `opening`: the window is new, and its device opens. `open`: the device plays. `missing`: it stopped
 * playing, or the chosen one didn't open. `none`: no device is open and none was asked for. A second
 * window starts that way.
 */
export type OutputStatus = 'opening' | 'open' | 'missing' | 'none';

/** What the window shows of a `streamline:local-output@1` instance. */
export type LocalOutputState = {
	deviceId: string | null;
	/** `null` when the host never had the device open. */
	deviceName: string | null;
	status: OutputStatus;
	/** Linear gain, from 0 to 1. */
	volume: number;
	/** The one that is saved, also while the user tries out another one. */
	delayMs: number;
};

export type OutputDevice = { id: string; name: string; isDefault: boolean };

/** Why a pick failed, after the error the host gave. */
export type PickFailure = 'noEngine' | 'notFound' | 'unsupported' | 'failed' | 'tooManyDevices';

type Fields = Record<string, unknown>;

const isFields = (value: unknown): value is Fields => typeof value === 'object' && value !== null;

const text = (value: unknown) => (typeof value === 'string' ? value : null);

const STATUSES: readonly OutputStatus[] = ['opening', 'open', 'missing', 'none'];

const PICK_FAILURES: readonly PickFailure[] = [
	'noEngine',
	'notFound',
	'unsupported',
	'failed',
	'tooManyDevices'
];

/** `undefined` until the host has published the output, which it never does without an audio engine. */
export function readLocalOutputState(state: Fields | undefined): LocalOutputState | undefined {
	if (!state) return undefined;
	const status = STATUSES.find((candidate) => candidate === state.status) ?? 'none';
	return {
		deviceId: text(state.deviceId),
		deviceName: text(state.deviceName),
		status,
		volume: typeof state.volume === 'number' ? state.volume : 1,
		delayMs: typeof state.delayMs === 'number' ? state.delayMs : 0
	};
}

/** What the device of an output is called, or its id when the app never saw it. */
export const deviceLabel = ({ deviceId, deviceName }: LocalOutputState): string =>
	deviceName ?? deviceId ?? '';

/**
 * What tells the window of an output from the others: its device, or that it has none. `undefined` while
 * the host has yet to say which device that is.
 */
export function outputTitle(output: LocalOutputState | undefined): string | undefined {
	switch (output?.status) {
		case undefined:
			return undefined;
		case 'opening':
			return output?.deviceName ?? undefined;
		case 'open':
			return deviceLabel(output);
		case 'missing':
			return m.local_output_device_missing({ device: deviceLabel(output) });
		case 'none':
			return m.local_output_title_no_device();
	}
}

/** The devices to play on in a `streamline:audio-devices@1` instance. */
export function readOutputDevices(state: Fields | undefined): OutputDevice[] {
	const listed = Array.isArray(state?.outputs) ? state.outputs : [];
	return listed
		.filter(isFields)
		.flatMap(({ id, name, isDefault }) =>
			typeof id === 'string' ? [{ id, name: text(name) ?? id, isDefault: isDefault === true }] : []
		);
}

/** An error the host gave that isn't one of the kinds of `PickFailure` reads as `failed`. */
export function readPickFailure(err: unknown): PickFailure {
	const kind = isFields(err) ? err.kind : undefined;
	return PICK_FAILURES.find((candidate) => candidate === kind) ?? 'failed';
}
