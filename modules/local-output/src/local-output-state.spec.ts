import { afterEach, describe, expect, it } from 'vitest';
import {
	outputTitle,
	readLocalOutputState,
	readOutputDevices,
	readPickFailure,
	type LocalOutputState
} from './local-output-state';
import { m } from './paraglide/messages.js';
import { getLocale, overwriteGetLocale } from './paraglide/runtime.js';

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
				volume: 0.5,
				delayMs: 20
			})
		).toEqual({
			deviceId: 'pipewire:headphones',
			deviceName: 'Headphones',
			status: 'missing',
			volume: 0.5,
			delayMs: 20
		});
	});

	it.each(['opening', 'open', 'missing', 'none'])('reads the status %s', (status) => {
		expect(readLocalOutputState({ status })?.status).toBe(status);
	});

	it('reads fields that are missing or of the wrong type as no device at full volume without a delay', () => {
		expect(
			readLocalOutputState({ deviceId: 3, status: 'gone', volume: 'loud', delayMs: '20' })
		).toEqual({
			deviceId: null,
			deviceName: null,
			status: 'none',
			volume: 1,
			delayMs: 0
		});
	});
});

describe('outputTitle', () => {
	const detectLocale = getLocale;

	afterEach(() => overwriteGetLocale(detectLocale));

	const open: LocalOutputState = {
		deviceId: 'pipewire:headphones',
		deviceName: 'Headphones',
		status: 'open',
		volume: 1,
		delayMs: 0
	};
	const none: LocalOutputState = {
		deviceId: null,
		deviceName: null,
		status: 'none',
		volume: 1,
		delayMs: 0
	};

	it('is the device, also while that opens', () => {
		expect(outputTitle(open)).toBe('Headphones');
		expect(outputTitle({ ...open, status: 'opening' })).toBe('Headphones');
	});

	it('says that the device is missing, as the list of devices does', () => {
		expect(outputTitle({ ...open, status: 'missing' })).toBe('Headphones (missing)');
		expect(outputTitle({ ...open, deviceName: null, status: 'missing' })).toBe(
			'pipewire:headphones (missing)'
		);

		overwriteGetLocale(() => 'nl');
		expect(outputTitle({ ...open, status: 'missing' })).toBe('Headphones (ontbreekt)');
	});

	it('says so without a device, in Dutch with the words of the list of devices', () => {
		expect(outputTitle(none)).toBe('no device');

		overwriteGetLocale(() => 'nl');
		expect(outputTitle(none)).toBe('geen uitvoerapparaat');
		expect(m.local_output_device_none().toLowerCase()).toBe(outputTitle(none));
	});

	it('is not known until the host says which device it is and what that is called', () => {
		expect(outputTitle(undefined)).toBeUndefined();
		expect(outputTitle({ ...none, status: 'opening' })).toBeUndefined();
		expect(outputTitle({ ...open, deviceName: null, status: 'opening' })).toBeUndefined();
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
