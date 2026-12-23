/**
 * What is at `x`, `y` in the page, looking through the toasts over a module window, so that a
 * drop on a toast lands in the window below it. The window marks its toasts `data-module-toasts`.
 */
export function elementUnderToasts(x: number, y: number): Element | null {
	return (
		document.elementsFromPoint(x, y).find((element) => !element.closest('[data-module-toasts]')) ??
		null
	);
}
