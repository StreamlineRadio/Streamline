import { commands, type DragInput, type HeldKeys } from '../lib/bindings';
import { webView2 } from '../lib/webview2-file-drag';

/** What the pointer was over when the button was last up, so what the user presses on next. */
let restsOn: EventTarget | null = null;
window.addEventListener(
	'pointerover',
	({ buttons, target }) => {
		if (buttons === 0) restsOn = target;
	},
	{ capture: true }
);

/**
 * What the browser and the system say about a press in the frame of a module. The page in the frame
 * can't change it, and is never told.
 *
 * WebKit shows all of it on the frame. WebView2 never has `:active` there, and `:hover` stays on
 * the frame until the user lets go. So there the system says whether the button is down and where
 * the pointer is.
 */
export class FramePresses {
	readonly #windowId: string;
	#asked: Promise<DragInput> | undefined;

	constructor(windowId: string) {
		this.#windowId = windowId;
	}

	/** Whether the user presses in this frame, right after its page said so. */
	async isIn(frame: HTMLIFrameElement): Promise<boolean> {
		if (!webView2()) return frame.matches(':active');
		// `:hover` goes when the pointer leaves the window. It mostly stays on the frame that the user
		// pressed in, but one that the pointer comes over in the same moment can get it.
		if (!frame.matches(':hover')) return false;
		const input = await this.#askSystem();
		return input?.pressedAt != null && restsOn === frame;
	}

	/** Where the pointer is, for a press that began in this frame. Null once the user let go. */
	async pointer(frame: HTMLIFrameElement): Promise<'inside' | 'outside' | null> {
		if (!webView2()) {
			if (!frame.matches(':active')) return null;
			return frame.matches(':hover') ? 'inside' : 'outside';
		}
		const pressedAt = (await this.#askSystem())?.pressedAt;
		if (!pressedAt) return null;
		const [x, y] = [pressedAt.x / devicePixelRatio, pressedAt.y / devicePixelRatio];
		return document.elementFromPoint(x, y) === frame ? 'inside' : 'outside';
	}

	/** What is held now, or null when the system can't tell. */
	async heldKeys(): Promise<HeldKeys | null> {
		return (await this.#askSystem())?.keys ?? null;
	}

	/** At most once for each animation frame, however often the page says that the user presses. */
	async #askSystem(): Promise<DragInput | null> {
		if (!this.#asked) {
			const asked = commands.moduleDragInput(this.#windowId);
			this.#asked = asked;
			requestAnimationFrame(() => asked.catch(() => {}).finally(() => (this.#asked = undefined)));
		}
		try {
			return await this.#asked;
		} catch (err) {
			console.warn('cannot ask the system about a drag', err);
			return null;
		}
	}
}
