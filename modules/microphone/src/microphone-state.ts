import { m } from './paraglide/messages.js';

/** The store interface the host publishes the microphone of each window in, under the id of the window. */
export const MICROPHONE_INTERFACE = 'streamline:microphone@1';

/** The store interface the host keeps the devices of the audio host in, while they come and go. */
export const AUDIO_DEVICES_INTERFACE = 'streamline:audio-devices@1';

/** `denied`: the system keeps the microphone from the app. It only records while this is `open`. */
export type MicrophoneStatus = 'opening' | 'open' | 'missing' | 'denied';

export type ChannelLevels = [left: number, right: number];

/** What the window shows of a `streamline:microphone@1` instance. */
export type MicrophoneState = {
	/** On air. It can still be for a moment when its device is gone. */
	isLive: boolean;
	/** On air without a button that is held. */
	isLocked: boolean;
	status: MicrophoneStatus;
	/** The device that is open, or the one that is missing. Without an id there is no device at all. */
	deviceId: string | null;
	deviceName: string | null;
	/** `null` while none is open. */
	channelCount: number | null;
	/** Linear, after the gain, also off air. */
	level: { peak: ChannelLevels; rms: ChannelLevels };
};

export type InputDevice = { id: string; name: string; isDefault: boolean };

type Fields = Record<string, unknown>;

const isFields = (value: unknown): value is Fields => typeof value === 'object' && value !== null;

const text = (value: unknown) => (typeof value === 'string' ? value : null);

const STATUSES: readonly MicrophoneStatus[] = ['opening', 'open', 'missing', 'denied'];

const channelLevels = (value: unknown): ChannelLevels =>
	Array.isArray(value) && value.length === 2 && value.every((level) => typeof level === 'number')
		? [value[0], value[1]]
		: [0, 0];

/** `undefined` until the host has published the microphone, which it never does without an audio engine. */
export function readMicrophoneState(state: Fields | undefined): MicrophoneState | undefined {
	if (!state) return undefined;
	const device = isFields(state.inputDevice) ? state.inputDevice : {};
	const level = isFields(state.level) ? state.level : {};
	return {
		isLive: state.isLive === true,
		isLocked: state.isLocked === true,
		status: STATUSES.find((candidate) => candidate === state.status) ?? 'missing',
		deviceId: text(device.id),
		deviceName: text(device.name),
		channelCount: typeof state.channelCount === 'number' ? state.channelCount : null,
		level: { peak: channelLevels(level.peak), rms: channelLevels(level.rms) }
	};
}

/** What the device is called, or its id when the app never saw it. */
export const deviceLabel = ({ deviceId, deviceName }: MicrophoneState): string =>
	deviceName ?? deviceId ?? '';

/** The microphone of a window in the list of the audio host, where one that is not open can be too. */
export const listedDevice = ({ deviceId }: MicrophoneState, devices: InputDevice[]) =>
	devices.find((device) => (deviceId === null ? device.isDefault : device.id === deviceId));

/**
 * What tells the window of a microphone from the others: its device, or that there is none. `undefined`
 * while the host has yet to say which device that is.
 */
export function microphoneTitle(
	microphone: MicrophoneState | undefined,
	devices: InputDevice[]
): string | undefined {
	if (!microphone) return undefined;
	const { status, deviceId, deviceName } = microphone;
	if (status === 'opening') return deviceName ?? undefined;
	if (status !== 'missing') return deviceLabel(microphone);
	const listed = listedDevice(microphone, devices);
	if (listed) return listed.name;
	return deviceId === null
		? m.microphone_title_none()
		: m.microphone_device_missing({ device: deviceLabel(microphone) });
}

/** The microphones in a `streamline:audio-devices@1` instance. */
export function readInputDevices(state: Fields | undefined): InputDevice[] {
	const listed = Array.isArray(state?.inputs) ? state.inputs : [];
	return listed
		.filter(isFields)
		.flatMap(({ id, name, isDefault }) =>
			typeof id === 'string' ? [{ id, name: text(name) ?? id, isDefault: isDefault === true }] : []
		);
}
