import type { HostStore } from './store.svelte';

export const AUDIO_CLOCK_INTERFACE = 'streamline:audio-clock@1';

/**
 * Whether the app has an audio engine. The host publishes the clock when the engine starts, before
 * any deck or output, and never without one.
 */
export const hasAudioEngine = (store: HostStore) =>
	store.state('audio-clock', AUDIO_CLOCK_INTERFACE) !== undefined;

/** A device that can pace the audio engine. */
export interface ClockDevice {
	id: string;
	name: string;
	isInput: boolean;
	/** The picked device is in the list too while nothing plays on it or records from it. */
	isThere: boolean;
	/** Whether a device that isn't there is plugged in, so a Local Output can play on it. */
	isPluggedIn: boolean;
	/** How many frames it takes or brings at once. `null` until it does, and while it isn't there. */
	bufferFrames: number | null;
}
