import type {
	CoverSize,
	ModuleDialog,
	ModuleQuestion,
	ModuleToast,
	SettingValue,
	SettingValues,
	SongDrag,
	SongDragPoint,
	StateSource
} from '@streamline/components';
import type { CommandError, NewWindowName, StoreUpdate } from '../lib/bindings';
import type { Theme } from '../lib/theme';
import type { Rect } from '../windows/geometry';

/**
 * What the page of a module asks the window around it, over the port that only they have. The page
 * chooses the id, and the answer has the same one. What it says later about a subscription, a toast,
 * a drag or a meter has the id that this started with.
 */
export type PageRequest = { id: number } & PageQuestion;

export type PageQuestion =
	| { kind: 'rpc'; instanceId: string; interface: string; command: string; payload: unknown }
	| { kind: 'coverArt'; songId: string; size: CoverSize }
	| { kind: 'subscribe'; interfaces: string[] }
	/** The module has the last update. The next one waits for this. */
	| { kind: 'acknowledge' }
	| { kind: 'unsubscribe' }
	| { kind: 'engineNow' }
	| { kind: 'showToast'; toast: ModuleToast }
	| { kind: 'closeToast' }
	/** The user pressed on something that has songs to drag. The other messages of a drag come after it. */
	| { kind: 'pressSongs' }
	| { kind: 'dragSongs'; songIds: string[]; at: SongDragPoint }
	/** The page gets the pointer until it is let go, also outside of the frame. The window doesn't. */
	| { kind: 'moveSongs'; at: SongDragPoint }
	| { kind: 'dropSongs'; at: SongDragPoint }
	| { kind: 'cancelSongs' }
	| { kind: 'takeSongs' }
	| { kind: 'stopTakingSongs' }
	| { kind: 'showMeter'; source: StateSource }
	/** A meter has no place yet when it starts. */
	| { kind: 'moveMeter'; place: MeterPlace }
	| { kind: 'hideMeter' }
	| { kind: 'ask'; question: ModuleQuestion }
	| { kind: 'openDialog'; dialog: ModuleDialog }
	| { kind: 'nameWindow'; name: NewWindowName }
	/** Of the page in the settings dialog. A page in a dialog has no toasts, songs, meters or name. */
	| { kind: 'saveSetting'; key: string; value: SettingValue }
	/** Of the page in a dialog that the module opened. */
	| { kind: 'closeDialog'; answer?: unknown }
	/** The last two are of both. */
	| { kind: 'setUnsaved'; unsaved: boolean }
	/** The user pressed Escape there, and the module had no use for it. */
	| { kind: 'escape' };

/** Where a meter is in the page. */
export interface MeterPlace {
	box: Rect;
	/** The part of it that the page shows, for example when it is halfway out of a list. */
	shown: Rect | null;
}

export type HostMessage =
	/**
	 * The first one. Whatever else a page has to know from its start goes in here. Only the page in the
	 * settings dialog gets `settings`, and only the one in a dialog that the module opened `dialog`.
	 */
	| {
			kind: 'connected';
			instanceId: string;
			language: string;
			theme: Theme;
			settings?: SettingValues;
			dialog?: { value: unknown };
	  }
	| { kind: 'themed'; theme: Theme }
	| { kind: 'answered'; id: number; value: unknown }
	| { kind: 'refused'; id: number; error: CommandError }
	| { kind: 'updated'; id: number; update: StoreUpdate }
	/** For a page that takes songs. */
	| { kind: 'songsDragged'; drag: SongDrag }
	| { kind: 'settingsChanged'; values: SettingValues };

/** 1 MiB for a payload, as in the host (`MAX_PAYLOAD_BYTES`), and room for the rest. */
const LONGEST_REQUEST = (1 << 20) + 4096;

/** 64 KiB for the value that goes to a dialog or comes back, and room for the rest. */
const LONGEST_DIALOG_REQUEST = (1 << 16) + 4096;

const longest = ({ kind }: PageRequest) =>
	kind === 'openDialog' || kind === 'closeDialog' ? LONGEST_DIALOG_REQUEST : LONGEST_REQUEST;

/** The request as it goes over the port, or `undefined` when it is too long. */
export function writeRequest(request: PageRequest): string | undefined {
	// The module can be plain JavaScript, and an answer that never comes is hard to find.
	if (!isPageRequest(request)) {
		throw new TypeError(`hostApi can't take these arguments (${(request as PageRequest).kind})`);
	}
	const text = JSON.stringify(request);
	return text.length > longest(request) ? undefined : text;
}

/**
 * Reads what came over the port, where a module can send anything. As a text, its length is known
 * before anything looks at what is in it.
 */
export function readRequest(data: unknown): PageRequest | undefined {
	if (typeof data !== 'string' || data.length > LONGEST_REQUEST) return undefined;
	try {
		const request: unknown = JSON.parse(data);
		return isPageRequest(request) && data.length <= longest(request) ? request : undefined;
	} catch {
		return undefined;
	}
}

const isText = (value: unknown) => typeof value === 'string';

const isSettingValue = (value: unknown) =>
	isText(value) || typeof value === 'boolean' || Number.isFinite(value);

/** In pixels. Browsers lay nothing out past this, and a calculation with it stays exact. */
const FARTHEST = 2 ** 25;

const isCoordinate = (value: unknown) => typeof value === 'number' && Math.abs(value) <= FARTHEST;

function isRect(data: unknown): data is Rect {
	const { x, y, width, height } = (data ?? {}) as Record<string, unknown>;
	const isLength = (value: unknown) => isCoordinate(value) && (value as number) >= 0;
	return isCoordinate(x) && isCoordinate(y) && isLength(width) && isLength(height);
}

function isMeterPlace(data: unknown): data is MeterPlace {
	const { box, shown } = (data ?? {}) as Record<string, unknown>;
	return isRect(box) && (shown === null || isRect(shown));
}

function isStateSource(data: unknown): data is StateSource {
	const source = (data ?? {}) as Record<string, unknown>;
	return isText(source.instance) && isText(source.interface);
}

/** As the library has them. So a drag takes nothing else to another module. */
const isSongId = (value: unknown) => isText(value) && /^[0-9a-f]{32}$/.test(value as string);

function isSongDragPoint(data: unknown): data is SongDragPoint {
	const { x, y, shift, copy } = (data ?? {}) as Record<string, unknown>;
	return (
		isCoordinate(x) && isCoordinate(y) && typeof shift === 'boolean' && typeof copy === 'boolean'
	);
}

/** Of the page in a dialog, in pixels. The height is that of the page in the settings dialog. */
const DIALOG_WIDTH = { smallest: 160, largest: 900 };
const DIALOG_HEIGHT = { smallest: 40, largest: 600 };

const isWithin = (value: unknown, { smallest, largest }: typeof DIALOG_WIDTH) =>
	typeof value === 'number' && value >= smallest && value <= largest;

const isTextOrNothing = (value: unknown) => value === undefined || isText(value);

function isQuestion(data: unknown): data is ModuleQuestion {
	const { title, text, confirm, cancel, destructive } = (data ?? {}) as Record<string, unknown>;
	return (
		isTextOrNothing(title) &&
		[text, confirm, cancel].every(isText) &&
		(destructive === undefined || typeof destructive === 'boolean')
	);
}

function isDialog(data: unknown): data is ModuleDialog {
	const { title, width, height } = (data ?? {}) as Record<string, unknown>;
	return isTextOrNothing(title) && isWithin(width, DIALOG_WIDTH) && isWithin(height, DIALOG_HEIGHT);
}

function isWindowName(data: unknown): data is NewWindowName {
	const { text, firstFreeOf } = (data ?? {}) as Record<string, unknown>;
	return isText(text) || (Array.isArray(firstFreeOf) && firstFreeOf.every(isText));
}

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
		case 'dragSongs':
			return (
				Array.isArray(request.songIds) &&
				request.songIds.length > 0 &&
				request.songIds.every(isSongId) &&
				isSongDragPoint(request.at)
			);
		case 'moveSongs':
		case 'dropSongs':
			return isSongDragPoint(request.at);
		case 'showMeter':
			return isStateSource(request.source);
		case 'moveMeter':
			return isMeterPlace(request.place);
		case 'ask':
			return isQuestion(request.question);
		case 'openDialog':
			return isDialog(request.dialog);
		case 'nameWindow':
			return isWindowName(request.name);
		case 'saveSetting':
			return isText(request.key) && isSettingValue(request.value);
		case 'setUnsaved':
			return typeof request.unsaved === 'boolean';
		case 'acknowledge':
		case 'unsubscribe':
		case 'engineNow':
		case 'closeToast':
		case 'pressSongs':
		case 'cancelSongs':
		case 'takeSongs':
		case 'stopTakingSongs':
		case 'hideMeter':
		case 'closeDialog':
		case 'escape':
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
