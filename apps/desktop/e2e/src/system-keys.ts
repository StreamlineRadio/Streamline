import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { promisify } from 'node:util';

/** The largest coordinate of X11, which stops at the edge of the screen. */
const FARTHEST = '32767';

async function xdotool(args: string[], display = process.env.DISPLAY): Promise<string> {
	try {
		const { stdout } = await promisify(execFile)('xdotool', args, {
			env: { ...process.env, DISPLAY: display }
		});
		return stdout;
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
	await xdotool(['mousemove', FARTHEST, FARTHEST]);
}

/**
 * Holds Shift for the whole display while `action` runs. WebDriver only tells the webview about a
 * key, and on X11 the app also asks the system. Under Wayland it can't, so there WebDriver is enough.
 */
export async function whileShiftIsHeld(action: () => Promise<unknown>): Promise<void> {
	if (process.env.WAYLAND_DISPLAY !== undefined) return void (await action());
	await xdotool(['keydown', 'Shift_L']);
	try {
		await action();
	} finally {
		await xdotool(['keyup', 'Shift_L']);
	}
}

/** The windows of a program on the display, with its popups. The oldest is first. */
export async function systemWindows(processId: number): Promise<string[]> {
	const windowIds = await xdotool([
		'search',
		'--all',
		'--onlyvisible',
		'--pid',
		String(processId),
		''
	]);
	return windowIds.split('\n').filter(Boolean);
}

/**
 * Clicks in a window with the mouse of the display, which also reaches what the page can't draw
 * itself. The window comes to the front for it.
 */
export async function clickSystemMouse(
	windowId: string,
	{ x, y }: { x: number; y: number }
): Promise<void> {
	const place = [Math.round(x), Math.round(y)].map(String);
	await xdotool(['windowraise', windowId]);
	await xdotool(['mousemove', '--window', windowId, ...place, 'click', '1']);
}

export async function pressSystemKeys(...keys: string[]): Promise<void> {
	await xdotool(['key', ...keys]);
}

export interface Display {
	/** For the app: X11, also when this runs under Wayland. */
	environment: Record<string, string>;
	/** Moves the mouse and presses its buttons, by the commands of xdotool. */
	useMouse: (...commands: (string | number)[]) => Promise<void>;
	stop: () => void;
}

/**
 * A display with one app on it and a mouse that no other test moves. A list or a menu that is open
 * only takes the mouse of the display: WebDriver sends its own to the webview.
 */
export async function startDisplay(): Promise<Display> {
	const server = spawn('Xvfb', ['-displayfd', '1', '-screen', '0', '1280x800x24'], {
		stdio: ['ignore', 'pipe', 'ignore']
	});
	try {
		await once(server, 'spawn');
	} catch (err) {
		throw new Error('This test needs a display of its own. Install the xvfb package.', {
			cause: err
		});
	}
	process.once('exit', () => server.kill());
	const [displayNumber] = (await once(server.stdout, 'data')) as [Buffer];
	const display = `:${String(displayNumber).trim()}`;
	return {
		environment: { DISPLAY: display, GDK_BACKEND: 'x11' },
		useMouse: async (...commands) => void (await xdotool(commands.map(String), display)),
		stop: () => server.kill()
	};
}
