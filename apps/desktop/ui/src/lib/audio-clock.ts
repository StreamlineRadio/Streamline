import type { StoreState } from './store-mirror';

export const AUDIO_CLOCK_INTERFACE = 'streamline:audio-clock@1';

/** A device that can pace the audio engine. */
export interface ClockDevice {
	id: string;
	name: string;
	isInput: boolean;
	/** The picked device is in the list too while nothing plays on it or records from it. */
	isThere: boolean;
	/** Whether a device that isn't there is plugged in, so a Local Output can play on it. */
	isPluggedIn?: boolean;
}

type PluggedDevice = { id: string; name: string };

/** `clock` is the state of the audio clock, and `audioDevices` has what is plugged in. */
export function readClockDevices(
	clock: StoreState | undefined,
	audioDevices: StoreState | undefined
): ClockDevice[] {
	const offered = (clock?.devices ?? []) as ClockDevice[];
	const inputs = (audioDevices?.inputs ?? []) as PluggedDevice[];
	const outputs = (audioDevices?.outputs ?? []) as PluggedDevice[];
	return offered.map((device) => {
		if (device.isThere) return device;
		const input = inputs.find(({ id }) => id === device.id);
		const plugged = input ?? outputs.find(({ id }) => id === device.id);
		if (!plugged) return device;
		// The host only knows the name of a device that was open since the app started.
		return { ...device, name: plugged.name, isInput: input !== undefined, isPluggedIn: true };
	});
}
