import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

const xdotool = (...args: string[]) => promisify(execFile)('xdotool', args);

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
