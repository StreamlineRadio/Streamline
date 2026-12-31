import { commands } from '../lib/bindings';

/** How a frame with the page of a module does. */
export type ModulePageState = 'alive' | 'hung';

/** How many times in a row a page may leave the question without an answer. */
export const MOST_UNANSWERED = 4;
/** Closer together, the page had no time to answer. The host asks every second. */
const SHORTEST_WAIT_MS = 900;

/** After this the next one goes, or a module that is slow to load would keep all others away. */
const LONGEST_TURN_MS = 1000;

/** One per frame: a window and its settings dialog can each have one. */
const modulePages = new Set<{ windowId: string; pageState: () => ModulePageState }>();

/** Has the host watch a frame of a window until the function it gives is called. */
export function watchModulePage(windowId: string, pageState: () => ModulePageState): () => void {
	const page = { windowId, pageState };
	modulePages.add(page);
	return () => void modulePages.delete(page);
}

/**
 * How the frames in this page do, by window: a window is hung when one of its frames is. The host
 * calls this every second (page_watch.rs), and a page that hangs doesn't answer it. Where a frame
 * has a process of its own (WebView2) this page goes on while the frame hangs, so it asks each
 * frame in turn.
 */
export function modulePageStates(): Record<string, ModulePageState> {
	const states: Record<string, ModulePageState> = {};
	for (const { windowId, pageState } of modulePages) {
		// Every frame is asked, also when another one of the window hangs already.
		const state = pageState();
		if (states[windowId] !== 'hung') states[windowId] = state;
	}
	return states;
}

interface Turn {
	windowId: string;
	open: () => void;
	timer?: ReturnType<typeof setTimeout>;
}

/** The first one has its turn. */
const turns: Turn[] = [];

let lastTold = Promise.resolve();

/** After what it was told before: two commands that are sent at once can arrive in either order. */
function tellTheHost(windowId: string | null): Promise<void> {
	lastTold = lastTold
		.then(() => commands.moduleOpening(windowId))
		.then(
			() => {},
			(err: unknown) => console.error("the host can't be told which module opens", err)
		);
	return lastTold;
}

async function startTurn(turn: Turn): Promise<void> {
	await tellTheHost(turn.windowId);
	if (turns[0] !== turn) return;
	clearTimeout(turn.timer);
	turn.timer = setTimeout(() => endTurn(turn), LONGEST_TURN_MS);
	turn.open();
}

function endTurn(turn: Turn): void {
	clearTimeout(turn.timer);
	const place = turns.indexOf(turn);
	if (place === -1) return;
	turns.splice(place, 1);
	if (place === 0) startFirstTurn();
}

function startFirstTurn(): void {
	if (turns.length > 0) void startTurn(turns[0]);
	else void tellTheHost(null);
}

/**
 * When WebKit cuts a script off, the answer of the host that came in meanwhile can get lost, and so
 * can the timer of a turn (page_watch.rs). Every module after it would wait for that forever.
 */
window.addEventListener('host-updates-lost', () => {
	lastTold = Promise.resolve();
	startFirstTurn();
});

/**
 * Calls `open` when the frame of this window may open its page: when no other one is busy with that,
 * and the host knows whose turn it is. The function it gives ends the turn, when the module has
 * loaded or its frame is gone. When the first thing a module does is hang, this page can't tell the
 * host anything any more, so that has to be there before.
 */
export function openInTurn(windowId: string, open: () => void): () => void {
	const turn = { windowId, open };
	turns.push(turn);
	if (turns[0] === turn) void startTurn(turn);
	return () => endTurn(turn);
}

/** Asks one frame whether it is there, and keeps count of the times it didn't say so. */
export class PageQuestion {
	#unanswered = 0;
	#askedAt = -Infinity;
	readonly #ask: () => void;

	constructor(ask: () => void) {
		this.#ask = ask;
	}

	answered(): void {
		this.#unanswered = 0;
	}

	/** Asks again. True when it has been silent for too long. */
	isUnanswered(): boolean {
		const now = performance.now();
		if (now - this.#askedAt >= SHORTEST_WAIT_MS && this.#unanswered <= MOST_UNANSWERED) {
			this.#askedAt = now;
			this.#unanswered += 1;
			this.#ask();
		}
		return this.#unanswered > MOST_UNANSWERED;
	}
}
