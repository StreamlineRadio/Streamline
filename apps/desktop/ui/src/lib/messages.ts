import * as messages from '../paraglide/messages.js';

type Message = (params?: Record<string, unknown>) => string;

/** Rust sends Paraglide message keys, never text. A key with no message shows as itself. */
export function translate(messageKey: string, params?: Record<string, unknown>): string {
	const message = (messages as unknown as Record<string, Message | undefined>)[messageKey];
	return message ? message(params) : messageKey;
}
