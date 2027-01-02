import type { Attachment } from 'svelte/attachments';
import { on } from 'svelte/events';

/**
 * What a `<select>` shows, which stays as it was while its popup may be open. WebKit leaves an open
 * popup as it was and picks by place, so in a list that changed under it a click would pick another
 * entry. Give the `<select>` the attachment `watch`, and call `release` once the user picked.
 */
export class SteadyList<List extends object> {
	#current: () => List;
	#held = $state.raw<List>();
	#popupTookFocus = false;

	constructor(current: () => List) {
		this.#current = current;
	}

	get shown(): List {
		return this.#held ?? this.#current();
	}

	release() {
		this.#held = undefined;
	}

	readonly watch: Attachment<HTMLSelectElement> = (select) => {
		const hold = () => {
			this.#held = this.#current();
			this.#popupTookFocus = false;
		};
		// After a key or when the focus goes. The popup has the focus while it is open.
		const releaseWithoutPopup = () => {
			if (document.hasFocus()) this.release();
		};
		const stops = [
			on(select, 'mousedown', (event) => {
				if (event.button === 0) hold();
			}),
			on(select, 'keydown', hold),
			on(select, 'keyup', releaseWithoutPopup),
			on(select, 'blur', releaseWithoutPopup),
			on(window, 'blur', () => (this.#popupTookFocus = true)),
			on(window, 'focus', () => {
				if (this.#popupTookFocus) this.release();
			}),
			// Chromium leaves the focus where it is, and says nothing of a click that closes the popup.
			// The page hears of the mouse again after that.
			on(window, 'pointermove', () => {
				if (this.#held && CSS.supports('selector(:open)') && !select.matches(':open')) {
					this.release();
				}
			})
		];
		return () => stops.forEach((stop) => stop());
	};
}
