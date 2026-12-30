export const AUDIO_CLOCK_INTERFACE = 'streamline:audio-clock@1';

/** A device that can pace the audio engine. */
export interface ClockDevice {
	id: string;
	name: string;
	isInput: boolean;
	/** The picked device is in the list too while it is missing. */
	isThere: boolean;
}
