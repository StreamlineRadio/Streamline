import { spawn } from 'node:child_process';
import { once } from 'node:events';
import type { Readable } from 'node:stream';
import { text } from 'node:stream/consumers';

/**
 * Gives every test file a display of its own when there is none, as on CI. The files run side by
 * side, and on one display their apps share the mouse, the focus and the selection: X11 has a single
 * selection, so an app that selects text takes it away from the app of another file.
 *
 * `--import` runs this in the process of each test file, and in the one that starts them, which
 * needs no display.
 */
if (
	process.platform === 'linux' &&
	process.env.NODE_TEST_CONTEXT !== undefined &&
	process.env.DISPLAY === undefined &&
	process.env.WAYLAND_DISPLAY === undefined
) {
	// Without `-noreset` it starts over whenever the last app on it closes.
	const server = spawn(
		'Xvfb',
		['-displayfd', '3', '-screen', '0', '1280x1024x24', '-nolisten', 'tcp', '-noreset'],
		{ stdio: ['ignore', 'ignore', 'ignore', 'pipe'] }
	);
	server.unref();
	process.on('exit', () => server.kill());
	// It picks a free number itself, and writes it once it is ready.
	const [displayNumber] = await Promise.all([
		text(server.stdio[3] as Readable),
		once(server, 'spawn')
	]);
	if (displayNumber === '') throw new Error('Xvfb stopped before it had a display');
	process.env.DISPLAY = `:${displayNumber.trim()}`;
}
