import type { EncodersHost } from '@streamline/module-encoders';
import { commands, type EncoderStatusView_Serialize } from '../lib/bindings';
import type { HostStore } from '../lib/store.svelte';

export const ENCODERS_MODULE_ID = 'streamline.encoders';
const STATUS_INTERFACE = 'streamline:encoder@1';

type LiveCounts =
	'bytes' | 'secondsEncoded' | 'listeners' | 'dropoutsPcm' | 'dropoutsNet' | 'bufferedSeconds';

/** The store holds the counts only once the first live batch of a run has arrived. */
type StoredStatus = Omit<EncoderStatusView_Serialize, LiveCounts> &
	Partial<Pick<EncoderStatusView_Serialize, LiveCounts>>;

/** The encoders module's host commands, from the bindings. A Rust change that it can't take fails the type check here. */
export function encodersHost(store: HostStore): EncodersHost {
	return {
		list: () => commands.encoderList(),
		save: (encoder) => commands.encoderSave(encoder),
		remove: (encoderId) => commands.encoderDelete(encoderId),
		start: (config) => commands.encoderStart(config),
		stop: (encoderId) => commands.encoderStop(encoderId),
		storePassword: (passwordRef, password) => commands.secretStore(passwordRef, password),
		chooseFallback: (fallback) => commands.secretChooseFallback(fallback),
		keepPasswordInMemory: (passwordRef, password) =>
			commands.secretKeepInMemory(passwordRef, password),
		status: (encoderId) => store.state(encoderId, STATUS_INTERFACE) as StoredStatus | undefined
	};
}
