import type { RunningApp } from './app.ts';

/**
 * A window that loses the focus closes its open menu. Apps of test files that run alongside take
 * the focus whenever they open, so a page that holds a menu open in a test would lose it by chance.
 * This drops the blur events of the system for the window itself. The blur events of the elements
 * in the page, and the ones the test sends itself, still pass. A page that is loaded again needs
 * it again.
 */
export const ignoreFocusLossOfTheSystem = (app: RunningApp) =>
	app.ui.executeScript(
		`window.addEventListener(
			'blur',
			(event) => {
				if (event.isTrusted && event.target === window) event.stopImmediatePropagation();
			},
			true
		);
		return null;`
	);
