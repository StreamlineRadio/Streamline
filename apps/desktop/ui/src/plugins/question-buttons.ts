/** The second click of a double-click, which was for what the button said before. */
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
