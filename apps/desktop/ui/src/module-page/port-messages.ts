import type { CoverSize, ModuleToast } from '@streamline/components';
import type { CommandError, StoreUpdate } from '../lib/bindings';
import type { Theme } from '../lib/theme';

/**
 * What the page of a module asks the window around it, over the port that only they have. The page
 * chooses the id, and the answer has the same one. What it says later about a subscription or a
 * toast has the id that this started with.
 */
export type PageRequest = { id: number } & PageQuestion;

export type PageQuestion =
	| { kind: 'rpc'; instanceId: string; interface: string; command: string; payload: unknown }
	| { kind: 'coverArt'; songId: string; size: CoverSize }
	| { kind: 'subscribe'; interfaces: string[] }
	/** The module has the last update. The next one waits for this. */
	| { kind: 'acknowledge' }
	| { kind: 'unsubscribe' }
	| { kind: 'showToast'; toast: ModuleToast }
	| { kind: 'closeToast' };

export type HostMessage =
	/** The first one. Whatever else a page has to know from its start goes in here. */
	| { kind: 'connected'; instanceId: string; language: string; theme: Theme }
	| { kind: 'themed'; theme: Theme }
	| { kind: 'answered'; id: number; value: unknown }
	| { kind: 'refused'; id: number; error: CommandError }
	| { kind: 'updated'; id: number; update: StoreUpdate };

/** 1 MiB for a payload, as in the host (`MAX_PAYLOAD_BYTES`), and room for the rest. */
const LONGEST_REQUEST = (1 << 20) + 4096;

/** The request as it goes over the port, or `undefined` when it is too long. */
export function writeRequest(request: PageRequest): string | undefined {
	// The module can be plain JavaScript, and an answer that never comes is hard to find.
	if (!isPageRequest(request)) {
		throw new TypeError(`hostApi can't take these arguments (${(request as PageRequest).kind})`);
	}
	const text = JSON.stringify(request);
	return text.length > LONGEST_REQUEST ? undefined : text;
}

/**
 * Reads what came over the port, where a module can send anything. As a text, its length is known
 * before anything looks at what is in it.
 */
export function readRequest(data: unknown): PageRequest | undefined {
	if (typeof data !== 'string' || data.length > LONGEST_REQUEST) return undefined;
	try {
		const request: unknown = JSON.parse(data);
		return isPageRequest(request) ? request : undefined;
	} catch {
		return undefined;
	}
}

const isText = (value: unknown) => typeof value === 'string';

function isPageRequest(data: unknown): data is PageRequest {
	const request = (data ?? {}) as Record<string, unknown>;
	if (!Number.isSafeInteger(request.id)) return false;
	switch (request.kind) {
		case 'rpc':
			return [request.instanceId, request.interface, request.command].every(isText);
		case 'coverArt':
			return isText(request.songId) && (request.size === 64 || request.size === 256);
		case 'subscribe':
			return Array.isArray(request.interfaces) && request.interfaces.every(isText);
		case 'showToast':
			return isToast(request.toast);
		case 'acknowledge':
		case 'unsubscribe':
		case 'closeToast':
			return true;
		default:
			return false;
	}
}

function isToast(data: unknown): data is ModuleToast {
	const { kind, text, lasting } = (data ?? {}) as Record<string, unknown>;
	return (
		['info', 'success', 'warning', 'error'].some((known) => known === kind) &&
		isText(text) &&
		(lasting === undefined || typeof lasting === 'boolean')
	);
}
