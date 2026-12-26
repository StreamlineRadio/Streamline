import { commands, type DragInput, type HeldKeys } from '../lib/bindings';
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

/** What can say that the user did something elsewhere. */
export const POINTER_NEWS = ['pointerdown', 'pointerup', 'message'] as const;

/**
 * What the user did somewhere else than in `frame`, when this event says so. A press in the frame
 * can't go together with that. The app hears it itself, or the page of another module says it.
 *
 * An open context menu has the mouse in WebView2, and so has a page that scrolls along with the
 * pointer after a click with the middle button. Then the app doesn't hear that the pointer leaves
 * the frame. The press that ends the scrolling isn't told either, only that the user lets go.
 */
export function doneElsewhere(event: Event, frame: EventTarget | null): 'pressed' | 'letGo' | null {
	if (event.type === 'pointerdown') return 'pressed';
	if (!webView2()) return null;
	if (event.type === 'pointerup') return 'letGo';
	if (!(event instanceof MessageEvent) || !isPageMessage(event.data)) return null;
	if (frame instanceof HTMLIFrameElement && event.source === frame.contentWindow) return null;
	const said = event.data.event;
	return said === 'pressed' || said === 'letGo' ? said : null;
}
for (const type of POINTER_NEWS) {
	window.addEventListener(
		type,
		(event) => {
			// Not when the user let go: after a drag to this frame the page where it began says so too.
			if (doneElsewhere(event, restsOn.target) !== 'pressed') return;
			restsOn = { target: null, since: event.timeStamp };
		},
		{ capture: true }
	);
}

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
		if (!answer?.pressedAt || restsOn.target !== frame) return false;
		// The pointer only came here after the question, so the answer is about a press elsewhere.
		if (restsOn.since > answer.askedAt) return false;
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
		if (!answer?.pressedAt) return null;
		const { askedAt, pressedAt } = answer;
		// The user can let go before the answer is here, so only the question is surely before that.
		this.#downAt = Math.max(this.#downAt, askedAt);
		// An open list of the page can hang over another window, and then the pointer is in the list.
		if (pressedAt.isCovered) return 'inside';
		const [x, y] = [pressedAt.x / devicePixelRatio, pressedAt.y / devicePixelRatio];
		return document.elementFromPoint(x, y) === frame ? 'inside' : 'outside';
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
		return !answer || answer.pressedAt !== null;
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
