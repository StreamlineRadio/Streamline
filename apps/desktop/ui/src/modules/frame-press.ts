import { elementUnderToasts } from '@streamline/components/internal';
import { commands, type DragInput, type HeldKeys, type Pointer } from '../lib/bindings';
import { webView2 } from '../lib/webview2-file-drag';
import { isPageMessage } from '../module-page/page-message';

/**
 * What the pointer was over when the button was last up, or null when that was outside of the
 * window. Also since when, on the clock of the events.
 */
let restsOn: { target: EventTarget | null; since: number } = { target: null, since: 0 };
for (const type of ['pointerout', 'pointerover'] as const) {
	window.addEventListener(
		type,
		({ buttons, target, timeStamp }) => {
			if (buttons !== 0) return;
			restsOn = { target: type === 'pointerover' ? target : null, since: timeStamp };
		},
		{ capture: true }
	);
}

window.addEventListener(
	'pointerdown',
	({ timeStamp }) => (restsOn = { target: null, since: timeStamp }),
	{ capture: true }
);

/** When the page of each module said last that the user presses in it, on the clock of the events. */
const saidPressedAt = new WeakMap<MessageEventSource, number>();
window.addEventListener('message', ({ data, source, timeStamp }) => {
	if (source && isPageMessage(data) && data.event === 'pressed') {
		saidPressedAt.set(source, timeStamp);
	}
});

/** What can say that the user did something elsewhere. */
export const POINTER_NEWS = ['pointerdown', 'pointerup', 'message'] as const;

interface PointerNews {
	what: 'pressed' | 'letGo';
	/** The page of a module that says so, which can say it when it isn't so. Null is the app itself. */
	page: MessageEventSource | null;
}

/**
 * What the user did somewhere else than in `frame`, when this event says so. A press in the frame
 * can't go together with that.
 *
 * An open context menu has the mouse in WebView2, and so has a page that scrolls along with the
 * pointer after a click with the middle button. Then the app doesn't hear that the pointer leaves
 * the frame. The press that ends the scrolling isn't told either, only that the user lets go.
 */
export function newsFromElsewhere(event: Event, frame: HTMLIFrameElement): PointerNews | null {
	if (event.type === 'pointerdown') return { what: 'pressed', page: null };
	if (!webView2()) return null;
	if (event.type === 'pointerup') return { what: 'letGo', page: null };
	if (!(event instanceof MessageEvent) || !isPageMessage(event.data)) return null;
	const { source, data } = event;
	if (source === frame.contentWindow) return null;
	return data.event === 'pressed' || data.event === 'letGo'
		? { what: data.event, page: source }
		: null;
}

const elementUnder = ({ x, y }: Pointer) =>
	document.elementFromPoint(x / devicePixelRatio, y / devicePixelRatio);

/** The page in a frame that the pointer is over, as the system says it. */
function pageUnder(pointer: Pointer): MessageEventSource | null {
	const element = pointer.isCovered ? null : elementUnder(pointer);
	return element instanceof HTMLIFrameElement ? element.contentWindow : null;
}

/** Nobody lets go in one page, goes to another one and presses there in less time than this. */
const NEXT_PRESS_MS = 100;

/**
 * What the browser and the system say about a press in the frame of a module. The page in the frame
 * can't change it, and is never told.
 *
 * WebKit shows all of it on the frame. WebView2 never has `:active` there, and until the user lets
 * go `:hover` mostly stays on the frame. So there the system says whether the button is down and
 * where the pointer is, and the frame is the one that the pointer was over before.
 */
export class FramePresses {
	readonly #windowId: string;
	#asked: Promise<DragInput & { askedAt: number }> | undefined;
	/** The last moment that the button was surely down, on the clock of the events. Only in WebView2. */
	#downAt = 0;

	constructor(windowId: string) {
		this.#windowId = windowId;
	}

	/** Whether the user presses in this frame, right after its page said so. */
	async isIn(frame: HTMLIFrameElement): Promise<boolean> {
		if (!webView2()) return frame.matches(':active');
		const answer = await this.#askSystem();
		if (!answer?.pointer?.isPressed || restsOn.target !== frame) return false;
		// The pointer only came here after the question, so the answer is about a press elsewhere.
		if (restsOn.since > answer.askedAt) return false;
		// A menu has the mouse, so the app didn't hear that the pointer went to the page that says this.
		const page = pageUnder(answer.pointer);
		if (page && page !== frame.contentWindow && saidPressedAt.get(page)! > restsOn.since)
			return false;
		this.#downAt = performance.now();
		return true;
	}

	/**
	 * Whether this event is from before the app knew that the button is down. The answer of the system
	 * can overtake the events of the pointer. So when the button is up in it, the user pressed later
	 * and elsewhere: a press in the frame gives no event before the user lets go.
	 */
	isFromBefore(event: PointerEvent): boolean {
		return event.buttons === 0 && event.timeStamp < this.#downAt;
	}

	/** Where the pointer is, for a press that began in this frame. Null once the user let go. */
	async pointer(frame: HTMLIFrameElement): Promise<'inside' | 'outside' | null> {
		if (!webView2()) {
			if (!frame.matches(':active')) return null;
			return frame.matches(':hover') ? 'inside' : 'outside';
		}
		const answer = await this.#askSystem();
		if (!answer?.pointer?.isPressed) return null;
		const { askedAt, pointer } = answer;
		// The user can let go before the answer is here, so only the question is surely before that.
		this.#downAt = Math.max(this.#downAt, askedAt);
		// An open list of the page can hang over another window, and then the pointer is in the list.
		if (pointer.isCovered) return 'inside';
		return elementUnder(pointer) === frame ? 'inside' : 'outside';
	}

	/** The page of a module that the pointer is over now. Only in WebView2. */
	async pageUnderPointer(): Promise<MessageEventSource | null> {
		if (!webView2()) return null;
		const pointer = (await this.#askSystem())?.pointer;
		return pointer ? pageUnder(pointer) : null;
	}

	/** Whether the button was down so shortly ago that the user can't have pressed elsewhere since. */
	get isStillDown(): boolean {
		return performance.now() - this.#downAt < NEXT_PRESS_MS;
	}

	/**
	 * The page in this frame says that the user presses or lets go in it. When the system says so too,
	 * the app knows what the pointer rests on, also when it didn't hear that the pointer came here.
	 */
	async hear(what: PointerNews['what'], frame: HTMLIFrameElement) {
		if (!webView2()) return;
		// The answer that is there already can be from before this.
		if (this.#asked) await new Promise(requestAnimationFrame);
		const answer = await this.#askSystem();
		if (!answer?.pointer || pageUnder(answer.pointer) !== frame.contentWindow) return;
		if (answer.pointer.isPressed !== (what === 'pressed')) return;
		if (restsOn.target === frame || restsOn.since > answer.askedAt) return;
		restsOn = { target: what === 'letGo' ? frame : null, since: answer.askedAt };
	}

	/**
	 * Whether the last press was no press of the main button in this frame. For WebKit, where the frame
	 * also looks pressed with the middle button. It keeps looking so while a list or a menu of its page
	 * is open and after that, because those have the mouse when the user lets go. Then the next move of
	 * the pointer looks like the end of a drag.
	 */
	async wasElsewhere(frame: HTMLIFrameElement): Promise<boolean> {
		const lastPress = (await this.#askSystem())?.lastPress;
		if (!lastPress) return false;
		if (lastPress.kind === 'elsewhere') return true;
		return elementUnderToasts(lastPress.x, lastPress.y) !== frame;
	}

	/**
	 * Whether the button is down again after an event without it. The system can say that it is down
	 * after such an event, and before the app hears of the event. Then the user let go and pressed
	 * elsewhere, which looks like one long press. So this always is a new question.
	 */
	async isPressedAgain(): Promise<boolean> {
		if (!webView2()) return false;
		this.#asked = undefined;
		const answer = await this.#askSystem();
		return !answer?.pointer || answer.pointer.isPressed;
	}

	/** What is held now, or null when the system can't tell. */
	async heldKeys(): Promise<HeldKeys | null> {
		return (await this.#askSystem())?.keys ?? null;
	}

	/** At most once for each animation frame, however often the page says that the user presses. */
	async #askSystem() {
		if (!this.#asked) {
			const askedAt = performance.now();
			const asked = commands
				.moduleDragInput(this.#windowId)
				.then((input) => ({ ...input, askedAt }));
			this.#asked = asked;
			const forget = () => {
				if (this.#asked === asked) this.#asked = undefined;
			};
			requestAnimationFrame(() => asked.catch(() => {}).finally(forget));
		}
		try {
			return await this.#asked;
		} catch (err) {
			console.warn('cannot ask the system about a drag', err);
			return null;
		}
	}
}
