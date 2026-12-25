import { waitUntil } from './wait.ts';
import type { Session } from './webdriver.ts';

/** Waits until every message has slid into its place. Before that its buttons can be outside the window. */
export const toastsAreInPlace = (ui: Session): Promise<boolean> =>
	waitUntil('the messages in their place', () =>
		ui.executeScript<boolean>(
			`return [...document.querySelectorAll('[data-toast-id]')].every(
				(toast) => toast.getAnimations().length === 0
			);`
		)
	);
