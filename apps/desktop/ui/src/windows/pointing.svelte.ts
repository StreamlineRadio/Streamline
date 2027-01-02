/** As long as it takes before the user only rests the pointer there. */
const SHOWS_AFTER_MS = 2000;

/**
 * Whether the user points at an element for a while, with the mouse or with the focus of the keyboard. It
 * is over when they leave the element, press something, or change the size of the app.
 */
export class Pointing {
	/** Where the element is, while they point at it. */
	at = $state.raw<DOMRect>();

	readonly attach = (element: HTMLElement) => {
		let timer: ReturnType<typeof setTimeout> | undefined;
		/**
		 * Not from `event.buttons`: when a window that is dragged comes under the pointer again, WebKit
		 * makes up a move of the mouse with no button down.
		 */
		let isButtonDown = false;

		const end = () => {
			clearTimeout(timer);
			this.at = undefined;
		};
		const start = () => {
			end();
			if (isButtonDown) return;
			timer = setTimeout(() => (this.at = element.getBoundingClientRect()), SHOWS_AFTER_MS);
		};

		const ended = new AbortController();
		const { signal } = ended;
		element.addEventListener('pointerenter', start, { signal });
		element.addEventListener('pointerleave', end, { signal });
		element.addEventListener('blur', end, { signal });
		element.addEventListener('focus', () => element.matches(':focus-visible') && start(), {
			signal
		});
		const inApp = { capture: true, signal };
		const press = () => {
			isButtonDown = true;
			end();
		};
		const letGo = () => (isButtonDown = false);
		window.addEventListener('pointerdown', press, inApp);
		window.addEventListener('pointerup', letGo, inApp);
		window.addEventListener('pointercancel', letGo, inApp);
		window.addEventListener('keydown', end, inApp);
		window.addEventListener('resize', end, inApp);
		return () => {
			ended.abort();
			end();
		};
	};
}
