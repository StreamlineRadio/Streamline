import type { RunningApp } from './app.ts';

/**
 * A window that loses the focus closes its open menu, and a field in it saves what is typed so far.
 * Apps of test files that run alongside take the focus whenever they open, so a page that holds a
 * menu open or types in a test would lose it by chance. This drops the blur events of the system,
 * for the window itself and for the element with the focus. That element stays the active one then,
 * and it doesn't when the focus goes elsewhere in the page. Those blur events still pass, and so do
 * the ones the test sends itself. A page that is loaded again needs it again.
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
