import type { EncodersHost } from '@streamline/module-encoders';
import { commands, type EncoderStatusView_Serialize } from '../lib/bindings';
import type { HostStore } from '../lib/store.svelte';

export const ENCODERS_MODULE_ID = 'streamline.encoders';
const STATUS_INTERFACE = 'streamline:encoder@1';
const METERS_INTERFACE = 'streamline:meters@1';
/** The master, which every encoder takes in Inc 1. */
const MASTER_METER = 'master';

type LiveCounts =
	'bytes' | 'secondsEncoded' | 'listeners' | 'dropoutsPcm' | 'dropoutsNet' | 'bufferedSeconds';

/** The store holds the counts only once the first live batch of a run has arrived. */
type StoredStatus = Omit<EncoderStatusView_Serialize, LiveCounts> &
	Partial<Pick<EncoderStatusView_Serialize, LiveCounts>>;

const levels = (value: unknown): [number, number] =>
	Array.isArray(value) && value.length === 2 && value.every((level) => typeof level === 'number')
		? [value[0], value[1]]
		: [0, 0];

/** The encoders module's host commands, from the bindings. A Rust change that it can't take fails the type check here. */
export function encodersHost(store: HostStore): EncodersHost {
	return {
		list: () => commands.encoderList(),
		save: (encoder) => commands.encoderSave(encoder),
		remove: (encoderId) => commands.encoderDelete(encoderId),
		start: (encoderId, entered) => commands.encoderStart(encoderId, entered ?? null),
		stop: (encoderId) => commands.encoderStop(encoderId),
		storePassword: (encoderId, server, password) =>
			commands.secretStore(encoderId, server, password),
		passwordServer: (encoderId) => commands.secretServer(encoderId),
		usePasswordForServer: (encoderId, server) => commands.secretUseForServer(encoderId, server),
		cancelPasswordForServer: (encoderId) => commands.secretCancelUseForServer(encoderId),
		chooseFallback: (fallback) => commands.secretChooseFallback(fallback),
		keepPasswordInMemory: (encoderId, server, password) =>
			commands.secretKeepInMemory(encoderId, server, password),
		status: (encoderId) => store.state(encoderId, STATUS_INTERFACE) as StoredStatus | undefined,
		masterLevel: () => levels(store.state(MASTER_METER, METERS_INTERFACE)?.rms)
	};
}
