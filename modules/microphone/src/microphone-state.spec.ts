import { describe, expect, it } from 'vitest';
import {
	microphoneTitle,
	readInputDevices,
	readMicrophoneState,
	type InputDevice
} from './microphone-state';

const desk = {
	isLive: true,
	isLocked: false,
	status: 'open',
	inputDevice: { id: 'pipewire:desk', name: 'Desk microphone' },
	channelCount: 2,
	level: { peak: [0.5, 0.25], rms: [0.2, 0.1] }
};

describe('readMicrophoneState', () => {
	it('reads what the host publishes', () => {
		expect(readMicrophoneState(desk)).toEqual({
			isLive: true,
			isLocked: false,
			status: 'open',
			deviceId: 'pipewire:desk',
			deviceName: 'Desk microphone',
			channelCount: 2,
			level: { peak: [0.5, 0.25], rms: [0.2, 0.1] }
		});
	});

	it('is off air and silent until the host says otherwise', () => {
		expect(readMicrophoneState({ status: 'opening', inputDevice: null })).toEqual({
			isLive: false,
			isLocked: false,
			status: 'opening',
			deviceId: null,
			deviceName: null,
			channelCount: null,
			level: { peak: [0, 0], rms: [0, 0] }
		});
	});

	it('has nothing while the host has not published the microphone', () => {
		expect(readMicrophoneState(undefined)).toBeUndefined();
	});
});

describe('readInputDevices', () => {
	it('reads the microphones and leaves the outputs', () => {
		const inputs = [{ id: 'a', name: 'Desk', isDefault: true, channels: 1 }];
		expect(readInputDevices({ inputs, outputs: [{ id: 'b', name: 'Speakers' }] })).toEqual([
			{ id: 'a', name: 'Desk', isDefault: true }
		]);
	});

	it('calls a device without a name by its id', () => {
		expect(readInputDevices({ inputs: [{ id: 'a' }] })).toEqual([
			{ id: 'a', name: 'a', isDefault: false }
		]);
	});

	it('is empty until the host has looked', () => {
		expect(readInputDevices(undefined)).toEqual([]);
	});
});

describe('microphoneTitle', () => {
	const titleOf = (changes: Record<string, unknown>, devices: InputDevice[] = []) =>
		microphoneTitle(readMicrophoneState({ ...desk, ...changes }), devices);

	it.each([
		['its device', {}, 'Desk microphone'],
		['that its device is missing', { status: 'missing' }, 'Desk microphone (missing)'],
		['that there is none', { status: 'missing', inputDevice: null }, 'no microphone'],
		[
			'that there is none any more, when the last one was the default',
			{ status: 'missing', inputDevice: { id: null, name: 'Desk microphone' } },
			'no microphone'
		],
		['its device while that opens', { status: 'opening' }, 'Desk microphone'],
		['its device when the system refuses it', { status: 'denied' }, 'Desk microphone']
	])('says %s', (_what, changes, title) => {
		expect(titleOf(changes)).toBe(title);
	});

	it('says no more than its device while that is there and does not open', () => {
		const devices = [{ id: 'pipewire:desk', name: 'Desk microphone', isDefault: true }];

		expect(titleOf({ status: 'missing' }, devices)).toBe('Desk microphone');
		const onDefault = { status: 'missing', inputDevice: { id: null, name: null } };
		expect(titleOf(onDefault, devices)).toBe('Desk microphone');
	});

	it('waits for the host', () => {
		expect(microphoneTitle(undefined, [])).toBeUndefined();
		expect(titleOf({ status: 'opening', inputDevice: null })).toBeUndefined();
	});
});
