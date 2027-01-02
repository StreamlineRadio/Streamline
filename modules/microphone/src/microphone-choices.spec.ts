import { describe, expect, it } from 'vitest';
import { readMicrophoneChoices } from './microphone-choices';

const never = {
	deviceId: null,
	channels: [0],
	bufferFrames: 256,
	gainDb: 0,
	selfMonitor: false,
	selfMonitorOnlyOnAir: false,
	monitorOutput: null
};

describe('readMicrophoneChoices', () => {
	it('has the values of the host for what was never chosen', () => {
		expect(readMicrophoneChoices({})).toEqual(never);
	});

	it('reads what was chosen', () => {
		const chosen = {
			deviceId: 'pipewire:desk',
			channels: [0, 1],
			bufferFrames: 64,
			gainDb: 6,
			selfMonitor: true,
			selfMonitorOnlyOnAir: true,
			monitorOutput: 'output-a'
		};
		expect(readMicrophoneChoices(chosen)).toEqual(chosen);
	});

	it('knows silence from a gain that was never chosen', () => {
		expect(readMicrophoneChoices({ gainDb: null }).gainDb).toBeNull();
	});

	it('takes no value that is not one', () => {
		const broken = { deviceId: 3, channels: [], bufferFrames: 'x', gainDb: 'loud', selfMonitor: 1 };
		expect(readMicrophoneChoices(broken)).toEqual(never);
	});
});
