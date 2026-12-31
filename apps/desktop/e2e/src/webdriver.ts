import { waitUntil } from './wait.ts';

const ELEMENT_KEY = 'element-6066-11e4-a52e-4f735466cecf';
const MODIFIER_KEYS = { ctrl: '\uE009', shift: '\uE008' };

/** The values WebDriver gives keys that have no character. */
export const KEYS = {
	alt: '\uE00A',
	backspace: '\uE003',
	ctrl: '\uE009',
	enter: '\uE007',
	escape: '\uE00C',
	tab: '\uE004',
	shift: '\uE008',
	space: '\uE00D',
	pageUp: '\uE00E',
	pageDown: '\uE00F',
	end: '\uE010',
	home: '\uE011',
	left: '\uE012',
	up: '\uE013',
	right: '\uE014',
	down: '\uE015',
	f10: '\uE03A'
};
export interface WindowRect {
	x: number;
	y: number;
	width: number;
	height: number;
}

const REQUEST_TIMEOUT_MS = 60_000;
const RELOAD_TIMEOUT_MS = 30_000;
/** The app hears of the pointer again about 0.2 seconds after the button went up. */
const KEYS_HELD_AFTER_DRAG_MS = 500;

interface ErrorValue {
	error: string;
	message: string;
}

const send = async <T>(
	method: 'GET' | 'POST' | 'DELETE',
	url: string,
	body?: object
): Promise<T> => {
	const response = await fetch(url, {
		method,
		headers: { 'content-type': 'application/json' },
		signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
		body: method === 'POST' ? JSON.stringify(body ?? {}) : undefined
	});
	const { value } = (await response.json()) as { value: T };
	if (!response.ok) {
		const { error, message } = value as ErrorValue;
		throw new Error(`${method} ${url}: ${error}: ${message}`);
	}
	return value;
};

/** A W3C WebDriver session with the main window of the app, through tauri-driver or WebKit's own driver. */
export class Session {
	readonly #url: string;

	private constructor(url: string) {
		this.#url = url;
	}

	/** Starts the app at `application` and waits until the driver has its window. */
	static async create(driverUrl: string, application: string, args: string[]): Promise<Session> {
		const { sessionId } = await send<{ sessionId: string }>('POST', `${driverUrl}/session`, {
			capabilities: { alwaysMatch: { 'tauri:options': { application, args } } }
		});
		return new Session(`${driverUrl}/session/${sessionId}`);
	}

	/** The same without tauri-driver, straight to the driver of WebKitGTK. */
	static async createInWebKitGtk(driverUrl: string, application: string): Promise<Session> {
		const { sessionId } = await send<{ sessionId: string }>('POST', `${driverUrl}/session`, {
			capabilities: {
				alwaysMatch: { 'webkitgtk:browserOptions': { binary: application, args: [] } }
			}
		});
		return new Session(`${driverUrl}/session/${sessionId}`);
	}

	/** Ends the session, which closes the app. */
	async close(): Promise<void> {
		await send('DELETE', this.#url);
	}

	/** Sets the size of the window, in pixels. */
	async resizeWindow(width: number, height: number): Promise<void> {
		await send('POST', `${this.#url}/window/rect`, { width, height });
	}

	/** Where the window is and its size. */
	windowRect(): Promise<WindowRect> {
		return send('GET', `${this.#url}/window/rect`);
	}

	/** Moves the window as well as sizing it. */
	async setWindowRect(rect: WindowRect): Promise<void> {
		await send('POST', `${this.#url}/window/rect`, rect);
	}

	async maximizeWindow(): Promise<void> {
		await send('POST', `${this.#url}/window/maximize`, {});
	}

	/** Un-maximizes the window, without saying where it goes. */
	async restoreWindow(): Promise<void> {
		await send('POST', `${this.#url}/window/rect`, {});
	}

	/** The windows of the app that the driver can work in. */
	windows(): Promise<string[]> {
		return send('GET', `${this.#url}/window/handles`);
	}

	/** From here on, everything is about this window. */
	async switchToWindow(handle: string): Promise<void> {
		await send('POST', `${this.#url}/window`, { handle });
	}

	/**
	 * From here on, everything is about the page in this frame, also where the places in it are.
	 * `null` goes back to the page of the window.
	 */
	async switchToFrame(selector: string | null): Promise<void> {
		const id = selector && { [ELEMENT_KEY]: await this.#find(selector) };
		await send('POST', `${this.#url}/frame`, { id });
	}

	title(): Promise<string> {
		return send('GET', `${this.#url}/title`);
	}

	async text(selector: string): Promise<string> {
		return send('GET', `${this.#url}/element/${await this.#find(selector)}/text`);
	}

	async click(selector: string): Promise<void> {
		await send('POST', `${this.#url}/element/${await this.#find(selector)}/click`);
	}

	/**
	 * For what is in a list that scrolls. The click of WebKit's driver leaves a control that is partly
	 * in view where it is, and then calls it not interactable.
	 */
	async scrollAndClick(selector: string): Promise<void> {
		await this.executeScript(
			`document.querySelector(arguments[0]).scrollIntoView({ block: 'nearest' }); return null;`,
			selector
		);
		await this.click(selector);
	}

	async type(selector: string, text: string): Promise<void> {
		await send('POST', `${this.#url}/element/${await this.#find(selector)}/value`, { text });
	}

	/**
	 * Types into the element that has the focus in the page. Not through `:focus`, which matches
	 * nothing while another window has the focus, such as the app of a test file that runs alongside.
	 */
	async typeInFocused(text: string): Promise<void> {
		const element = await send<Record<string, string>>('GET', `${this.#url}/element/active`);
		await send('POST', `${this.#url}/element/${element[ELEMENT_KEY]}/value`, { text });
	}

	/**
	 * Moves the mouse pointer to `to`, in viewport pixels, with no button pressed, and returns after
	 * `durationMs`.
	 */
	async movePointer(to: { x: number; y: number }, durationMs = 300): Promise<void> {
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [
						{
							type: 'pointerMove',
							duration: durationMs,
							x: Math.round(to.x),
							y: Math.round(to.y)
						}
					]
				}
			]
		});
	}

	/**
	 * Moves the mouse pointer to `to`, in viewport pixels, and keeps it there while `action` runs. The
	 * mouse of the display can also move into the page, see `drag`, and until `action` is done the
	 * page drops what comes from any other place.
	 */
	async withPointerAt(to: { x: number; y: number }, action: () => Promise<void>): Promise<void> {
		const [x, y] = [Math.round(to.x), Math.round(to.y)];
		const types = ['over', 'enter', 'move', 'out', 'leave'].flatMap((what) => [
			`pointer${what}`,
			`mouse${what}`
		]);
		await this.executeScript(
			`const [x, y, types] = arguments;
			window.dropOtherPlaces = (event) => {
				if (event.clientX !== x || event.clientY !== y) event.stopImmediatePropagation();
			};
			for (const type of types) window.addEventListener(type, window.dropOtherPlaces, true);
			return null;`,
			x,
			y,
			types
		);
		try {
			await this.movePointer(to, 0);
			await action();
		} finally {
			await this.executeScript(
				`for (const type of arguments[0]) window.removeEventListener(type, window.dropOtherPlaces, true);
				return null;`,
				types
			);
		}
	}

	/**
	 * The apps of the other test files run at the same time on the same display. When one of their
	 * windows opens or closes, the page gets a mouse move from where the mouse of the display is,
	 * with no button down. In the middle of a press that turns a click into a drag, and a drag
	 * follows it. The driver's own moves have the button set while it is down, so while the left
	 * button is down the page drops the moves that have none. Nothing is pressed again: a click the
	 * app loses stays lost. The page hears nothing of a press in a frame, so `drag` says it itself.
	 */
	async #ignoreMovesOfTheSystemInAPress(): Promise<void> {
		await this.executeScript(
			`if (window.ignoresMovesOfTheSystem) return null;
			window.ignoresMovesOfTheSystem = true;
			let isDown = false;
			const follow = (event) => {
				if (event.isTrusted) isDown = event.type === 'pointerdown' && event.button === 0;
			};
			const drop = (event) => {
				if (!(isDown || window.isInADrag) || !event.isTrusted || event.buttons !== 0) return;
				event.preventDefault();
				event.stopImmediatePropagation();
			};
			for (const type of ['pointerdown', 'pointerup', 'pointercancel']) {
				window.addEventListener(type, follow, true);
			}
			for (const type of ['pointermove', 'mousemove']) window.addEventListener(type, drop, true);
			return null;`
		);
	}

	/**
	 * Presses the left mouse button at `from`, moves to `to` and lets go, in viewport pixels. With
	 * `hold` the button stays down until `release`.
	 *
	 * `beforeLettingGo` runs at `to`, with the button still down. The keys go up a while after the
	 * button, as nobody lets go of both at once.
	 */
	async drag(
		from: { x: number; y: number },
		to: { x: number; y: number },
		{
			hold = false,
			modifiers = [],
			beforeLettingGo
		}: {
			hold?: boolean;
			modifiers?: (keyof typeof MODIFIER_KEYS)[];
			beforeLettingGo?: () => Promise<unknown>;
		} = {}
	): Promise<void> {
		const mouse = (...actions: object[]) => ({
			type: 'pointer',
			id: 'mouse',
			parameters: { pointerType: 'mouse' },
			actions
		});
		const keys = (...actions: { type: string; duration?: number }[]) =>
			modifiers.map((modifier) => ({
				type: 'key',
				id: `key-${modifier}`,
				actions: actions.map((action) =>
					action.type === 'pause' ? action : { ...action, value: MODIFIER_KEYS[modifier] }
				)
			}));
		await this.#ignoreMovesOfTheSystemInAPress();
		await this.executeScript('window.isInADrag = true; return null;');
		try {
			await send('POST', `${this.#url}/actions`, {
				actions: [
					...keys({ type: 'keyDown' }),
					mouse(
						{ type: 'pointerMove', duration: 0, x: Math.round(from.x), y: Math.round(from.y) },
						{ type: 'pointerDown', button: 0 },
						{ type: 'pause', duration: 100 },
						{ type: 'pointerMove', duration: 300, x: Math.round(to.x), y: Math.round(to.y) }
					)
				]
			});
			if (hold) return;
			await beforeLettingGo?.();
			await send('POST', `${this.#url}/actions`, {
				actions: [
					mouse({ type: 'pointerUp', button: 0 }),
					...keys(
						{ type: 'keyDown' },
						{ type: 'pause', duration: KEYS_HELD_AFTER_DRAG_MS },
						{ type: 'keyUp' }
					)
				]
			});
		} finally {
			await this.executeScript('window.isInADrag = false; return null;');
		}
	}

	async release(): Promise<void> {
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [{ type: 'pointerUp', button: 0 }]
				}
			]
		});
	}

	/**
	 * Presses and releases a mouse button once at `at`, in viewport pixels, with the keys held that
	 * `modifiers` names. `button` 2 is the right one. WebKitGTK's driver never lets go of the right
	 * button: after a right click, the page gets no pointer events for the left button any more, so
	 * only click and keyboard events work.
	 */
	async clickAt(
		at: { x: number; y: number },
		{
			button = 0,
			modifiers = []
		}: { button?: number; modifiers?: (keyof typeof MODIFIER_KEYS)[] } = {}
	): Promise<void> {
		await this.#ignoreMovesOfTheSystemInAPress();
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [
						{ type: 'pointerMove', duration: 0, x: Math.round(at.x), y: Math.round(at.y) },
						{ type: 'pointerDown', button },
						{ type: 'pointerUp', button },
						{ type: 'pause', duration: 0 }
					]
				},
				...modifiers.map((modifier) => ({
					type: 'key',
					id: `key-${modifier}`,
					actions: [
						{ type: 'keyDown', value: MODIFIER_KEYS[modifier] },
						{ type: 'pause', duration: 0 },
						{ type: 'pause', duration: 0 },
						{ type: 'keyUp', value: MODIFIER_KEYS[modifier] }
					]
				}))
			]
		});
	}

	/** Holds the keys down together, in this order, and lets go of them again. The page element with the focus gets them. */
	async press(...keys: string[]): Promise<void> {
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'key',
					id: 'keyboard',
					actions: [
						...keys.map((key) => ({ type: 'keyDown', value: key })),
						...[...keys].reverse().map((key) => ({ type: 'keyUp', value: key }))
					]
				}
			]
		});
	}

	/**
	 * Types over what the field in focus holds, key by key. It doesn't select the old text first:
	 * the apps on an X display share one selection, so that is gone once another test selects something.
	 */
	async typeOver(text: string): Promise<void> {
		const { length } = await this.executeScript<string>('return document.activeElement.value;');
		await this.press(KEYS.end);
		for (let left = length; left > 0; left -= 1) await this.press(KEYS.backspace);
		for (const key of text) await this.press(key);
	}

	/** Presses and releases the left mouse button twice at `at`, in viewport pixels. */
	doubleClick(at: { x: number; y: number }): Promise<void> {
		return this.clickTimes(at, 2);
	}

	/** Presses and releases the left mouse button three times at `at`, in viewport pixels. */
	tripleClick(at: { x: number; y: number }): Promise<void> {
		return this.clickTimes(at, 3);
	}

	async clickTimes(at: { x: number; y: number }, count: number): Promise<void> {
		const click = [
			{ type: 'pointerDown', button: 0 },
			{ type: 'pointerUp', button: 0 }
		];
		await this.#ignoreMovesOfTheSystemInAPress();
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [
						{ type: 'pointerMove', duration: 0, x: Math.round(at.x), y: Math.round(at.y) },
						...Array.from({ length: count }, () => click).flat()
					]
				}
			]
		});
	}

	/** A PNG of the element, as the page paints it. */
	async screenshot(selector: string): Promise<Buffer> {
		const png = await send<string>(
			'GET',
			`${this.#url}/element/${await this.#find(selector)}/screenshot`
		);
		return Buffer.from(png, 'base64');
	}

	executeScript<T>(script: string, ...args: unknown[]): Promise<T> {
		return send('POST', `${this.#url}/execute/sync`, { script, args });
	}

	/**
	 * Reloads the page and returns once the new page is there. The old page keeps answering until
	 * the new one takes over, so waiting for what the page shows can match the old one.
	 */
	async reload(): Promise<void> {
		await this.executeScript('window.pageBeforeReload = true; location.reload(); return null;');
		await waitUntil(
			'the page to reload',
			async () => !(await this.executeScript<boolean>('return window.pageBeforeReload === true;')),
			RELOAD_TIMEOUT_MS
		);
	}

	async #find(selector: string): Promise<string> {
		const element = await send<Record<string, string>>('POST', `${this.#url}/element`, {
			using: 'css selector',
			value: selector
		});
		return element[ELEMENT_KEY];
	}
}
