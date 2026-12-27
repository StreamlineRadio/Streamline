// A question comes up in the place of a menu or of the question before it, so what is left of a press
// on those lands on it: the second click of a double-click, or a key that is held.

export const isLeftOver = (event: MouseEvent) => event.detail > 1;

/** For the button that cancels. In a very small window it is below the question, which has to be in view. */
export const focusInPlace = (button: HTMLButtonElement | undefined) =>
	button?.focus({ preventScroll: true });

/** The same, also when the question comes from a menu: WebKit then still scrolls to the button after
this. Only `scrollTo` calls that off, also when the dialog is at its top. */
export function takeFocus(button: HTMLButtonElement) {
	focusInPlace(button);
	requestAnimationFrame(() => button.closest('[role="dialog"]')?.scrollTo(0, 0));
}

export function dropHeldKey(event: KeyboardEvent) {
	if (event.repeat && event.key === 'Enter') event.preventDefault();
}
