import { describe, expect, it } from 'vitest';
import { readLocalOutputState, readOutputDevices, readPickFailure } from './local-output-state';

describe('readLocalOutputState', () => {
	it('is undefined until the host has published the output', () => {
		expect(readLocalOutputState(undefined)).toBeUndefined();
	});

	it('reads the device, its name, the status and the volume', () => {
		expect(
			readLocalOutputState({
				deviceId: 'pipewire:headphones',
				deviceName: 'Headphones',
				status: 'missing',
				volume: 0.5
			})
		).toEqual({
			deviceId: 'pipewire:headphones',
			deviceName: 'Headphones',
			status: 'missing',
			volume: 0.5
		});
	});

	it.each(['opening', 'open', 'missing', 'none'])('reads the status %s', (status) => {
		expect(readLocalOutputState({ status })?.status).toBe(status);
	});

	it('reads fields that are missing or of the wrong type as no device at full volume', () => {
		expect(readLocalOutputState({ deviceId: 3, status: 'gone', volume: 'loud' })).toEqual({
			deviceId: null,
			deviceName: null,
			status: 'none',
			volume: 1
		});
	});
});

describe('readOutputDevices', () => {
	it('has no devices until the host has published them', () => {
		expect(readOutputDevices(undefined)).toEqual([]);
	});

	it('reads the devices to play on, in the order of the host', () => {
		const speakers = { id: 'pipewire:speakers', name: 'Speakers', isDefault: false };
		const headset = { id: 'pipewire:headset', name: 'Headset', isDefault: true };

		expect(
			readOutputDevices({
				outputs: [speakers, headset],
				inputs: [{ id: 'pipewire:microphone', name: 'Microphone', isDefault: true, channels: 1 }]
			})
		).toEqual([speakers, headset]);
	});

	it('leaves out what has no id, and names a device without a name by its id', () => {
		expect(
			readOutputDevices({ outputs: [null, { name: 'Speakers' }, { id: 'alsa:hw:0,0' }] })
		).toEqual([{ id: 'alsa:hw:0,0', name: 'alsa:hw:0,0', isDefault: false }]);
	});
});

describe('readPickFailure', () => {
	it('reads the kind of the error the host gave', () => {
		for (const kind of [
			'noEngine',
			'notFound',
			'unsupported',
			'failed',
			'tooManyDevices'
		] as const) {
			expect(readPickFailure({ kind, message: 'why' })).toBe(kind);
		}
	});

	it('reads any other error as a device that did not open', () => {
		for (const err of [{ kind: 'invalid', message: 'too long' }, 'broken', null, new Error('x')]) {
			expect(readPickFailure(err)).toBe('failed');
		}
	});
});
