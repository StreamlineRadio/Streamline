import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

async function xdotool(...args: string[]): Promise<void> {
	try {
		await promisify(execFile)('xdotool', args);
	} catch (err) {
		if ((err as NodeJS.ErrnoException).code !== 'ENOENT') throw err;
		throw new Error('This test needs xdotool to hold a key on X11. Install the xdotool package.', {
			cause: err
		});
	}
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
