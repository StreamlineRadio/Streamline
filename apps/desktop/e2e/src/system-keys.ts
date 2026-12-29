import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { waitUntil } from './wait.ts';
import type { Session } from './webdriver.ts';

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

/**
 * Selects the word at `from` and drags it to `to`, in viewport pixels, with the mouse of the display.
 * The system does the dragging of text, and it doesn't follow the pointer of WebDriver.
 */
export async function dragWordWithSystemMouse(
	ui: Session,
	from: { x: number; y: number },
	to: { x: number; y: number }
): Promise<void> {
	// What the window manager puts around the page isn't in `screenX` and `screenY`, so the page says
	// where it hears the mouse.
	const start = await ui.executeScript<{ x: number; y: number }>(
		`addEventListener('mousemove', ({ clientX, clientY }) => {
			window.heardMouseAt = { x: clientX, y: clientY };
		}, { capture: true });
		return { x: screenX + Math.round(innerWidth / 2), y: screenY + Math.round(innerHeight / 2) };`
	);
	const moveTo = (at: { x: number; y: number }) =>
		xdotool('mousemove', String(Math.round(at.x)), String(Math.round(at.y)));
	await moveTo({ x: start.x - 1, y: start.y });
	await moveTo(start);
	const heard = await waitUntil('the mouse of the display in the page', () =>
		ui.executeScript<{ x: number; y: number } | null>('return window.heardMouseAt ?? null;')
	);
	const onDisplay = (at: { x: number; y: number }) => ({
		x: start.x + at.x - heard.x,
		y: start.y + at.y - heard.y
	});
	await moveTo(onDisplay(from));
	await xdotool('click', '--repeat', '2', '1');
	// Or the press would be the third click, which selects everything.
	await new Promise((resolve) => setTimeout(resolve, 1_000));
	await xdotool('mousedown', '1');
	for (let step = 1; step <= 10; step++) {
		const at = (axis: 'x' | 'y') => from[axis] + ((to[axis] - from[axis]) * step) / 10;
		await moveTo(onDisplay({ x: at('x'), y: at('y') }));
		await new Promise((resolve) => setTimeout(resolve, 50));
	}
	await xdotool('mouseup', '1');
}
