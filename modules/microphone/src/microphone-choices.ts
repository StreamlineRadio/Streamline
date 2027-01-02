/** What the user chose for a microphone, as the settings of its window have it. */
export type MicrophoneChoices = {
	/** `null` is the default microphone, whichever that is. */
	deviceId: string | null;
	/** The channel that is heard on both sides, or those for the left and the right. They count from 0. */
	channels: number[];
	bufferFrames: number;
	/** `null` is silence. */
	gainDb: number | null;
	selfMonitor: boolean;
	selfMonitorOnlyOnAir: boolean;
	/** The id of the Local Output window to hear yourself in. `null` is the first one. */
	monitorOutput: string | null;
};

/** A Local Output window of the layout, in its order. */
export type LocalOutputWindow = { id: string; title: string };

export const MAX_GAIN_DB = 24;

const isChannels = (value: unknown): value is number[] =>
	Array.isArray(value) && value.length > 0 && value.every(Number.isInteger);

/** What was never chosen has the value that the host takes for it. */
export function readMicrophoneChoices(settings: Record<string, unknown>): MicrophoneChoices {
	const { deviceId, channels, bufferFrames, gainDb, monitorOutput } = settings;
	return {
		deviceId: typeof deviceId === 'string' ? deviceId : null,
		channels: isChannels(channels) ? channels : [0],
		bufferFrames: typeof bufferFrames === 'number' ? bufferFrames : 256,
		gainDb: typeof gainDb === 'number' || gainDb === null ? gainDb : 0,
		selfMonitor: settings.selfMonitor === true,
		selfMonitorOnlyOnAir: settings.selfMonitorOnlyOnAir === true,
		monitorOutput: typeof monitorOutput === 'string' ? monitorOutput : null
	};
}
