import type { RunningApp } from './app.ts';

/**
 * A window that loses the focus closes its open menu, and saves what is typed in a field so far.
 * Apps of test files that run alongside take the focus whenever they open, so a test would lose its
 * menu, or save half of a text, by chance. This drops the blur events that come from the system: of
 * the window, and of the element that still has the focus in the page. A blur that the test causes,
 * with a Tab or a click elsewhere, still passes: by then the element has lost the focus in the page.
 * So do the ones the test sends itself. A page that is loaded again needs it again.
 */
export const ignoreFocusLossOfTheSystem = (app: RunningApp) =>
	app.ui.executeScript(
		`window.addEventListener(
			'blur',
			(event) => {
				const isOfTheSystem = event.target === window || event.target === document.activeElement;
				if (event.isTrusted && isOfTheSystem) event.stopImmediatePropagation();
			},
			true
		);
		return null;`
	);
