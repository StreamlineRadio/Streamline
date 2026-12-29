import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

/** The largest coordinate of X11, which stops at the edge of the screen. */
const FARTHEST = '32767';

async function xdotool(...args: string[]): Promise<void> {
	try {
		await promisify(execFile)('xdotool', args);
	} catch (err) {
		if ((err as NodeJS.ErrnoException).code !== 'ENOENT') throw err;
		throw new Error(
			'This test needs xdotool for the keys and the mouse of X11. Install the xdotool package.',
			{ cause: err }
		);
	}
}

/**
 * Moves the mouse of the display to the corner of the screen, away from all windows. WebDriver has a
 * pointer of its own. The apps of the other test files run on the same display, and when one of their
 * windows opens or closes, the webview hears that the pointer is where the mouse of the display is.
 * After a drag out of a module, the app would take that for the place where the user let go.
 *
 * The app has to run already: an X server without any window starts over, with the mouse in the middle.
 */
export async function putSystemMouseAside(): Promise<void> {
	if (process.env.WAYLAND_DISPLAY !== undefined) return;
	await xdotool('mousemove', FARTHEST, FARTHEST);
}

/**
 * Holds Shift for the whole display while `action` runs. WebDriver only tells the webview about a
 * key, and on X11 the app also asks the system. Under Wayland it can't, so there WebDriver is enough.
 */
export async function whileShiftIsHeld(action: () => Promise<unknown>): Promise<void> {
	if (process.env.WAYLAND_DISPLAY !== undefined) return void (await action());
	await xdotool('keydown', 'Shift_L');
	try {
		await action();
	} finally {
		await xdotool('keyup', 'Shift_L');
	}
}
