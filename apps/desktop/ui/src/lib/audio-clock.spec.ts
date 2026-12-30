import { describe, expect, it } from 'vitest';
import { readClockDevices } from './audio-clock';

const plugged = { id: 'host:headset', name: 'Headset', isDefault: false };
const picked = { id: 'host:headset', name: 'host:headset', isInput: false, isThere: false };

describe('readClockDevices', () => {
	it('has no devices until the host has published them', () => {
		expect(readClockDevices(undefined, undefined)).toEqual([]);
	});

	it('leaves the devices that are open and the ones that are gone as they are', () => {
		const open = { id: 'host:speakers', name: 'Speakers', isInput: false, isThere: true };

		const devices = readClockDevices(
			{ devices: [open, picked] },
			{ outputs: [{ ...plugged, id: open.id }], inputs: [] }
		);

		expect(devices).toEqual([open, picked]);
	});

	it.each([
		['plays', { outputs: [plugged], inputs: [] }, false],
		['records', { outputs: [], inputs: [plugged] }, true]
	])('knows a device that %s and is plugged in, by its name', (_what, audioDevices, isInput) => {
		const devices = readClockDevices({ devices: [picked] }, audioDevices);

		expect(devices).toEqual([{ ...picked, name: 'Headset', isInput, isPluggedIn: true }]);
	});
});
