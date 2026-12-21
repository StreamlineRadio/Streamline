const ELEMENT_KEY = 'element-6066-11e4-a52e-4f735466cecf';
const REQUEST_TIMEOUT_MS = 60_000;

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

/** A W3C WebDriver session with the main window of the app, through tauri-driver. */
export class Session {
	readonly #url: string;

	private constructor(url: string) {
		this.#url = url;
	}

	/** Starts the app at `application` and waits until the driver has its window. */
	static async create(driverUrl: string, application: string): Promise<Session> {
		const { sessionId } = await send<{ sessionId: string }>('POST', `${driverUrl}/session`, {
			capabilities: { alwaysMatch: { 'tauri:options': { application } } }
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

	title(): Promise<string> {
		return send('GET', `${this.#url}/title`);
	}

	async text(selector: string): Promise<string> {
		return send('GET', `${this.#url}/element/${await this.#find(selector)}/text`);
	}

	async click(selector: string): Promise<void> {
		await send('POST', `${this.#url}/element/${await this.#find(selector)}/click`);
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

	/** Moves the mouse pointer to `to`, in viewport pixels, in steps and with no button pressed. */
	async movePointer(to: { x: number; y: number }): Promise<void> {
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [
						{ type: 'pointerMove', duration: 300, x: Math.round(to.x), y: Math.round(to.y) }
					]
				}
			]
		});
	}

	/** Presses the left mouse button at `from`, moves to `to` and lets go, in viewport pixels. */
	async drag(from: { x: number; y: number }, to: { x: number; y: number }): Promise<void> {
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [
						{ type: 'pointerMove', duration: 0, x: Math.round(from.x), y: Math.round(from.y) },
						{ type: 'pointerDown', button: 0 },
						{ type: 'pause', duration: 100 },
						{ type: 'pointerMove', duration: 300, x: Math.round(to.x), y: Math.round(to.y) },
						{ type: 'pointerUp', button: 0 }
					]
				}
			]
		});
	}

	/** Presses and releases the left mouse button once at `at`, in viewport pixels. */
	async clickAt(at: { x: number; y: number }): Promise<void> {
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [
						{ type: 'pointerMove', duration: 0, x: Math.round(at.x), y: Math.round(at.y) },
						{ type: 'pointerDown', button: 0 },
						{ type: 'pointerUp', button: 0 }
					]
				}
			]
		});
	}

	/** Presses and releases the left mouse button twice at `at`, in viewport pixels. */
	async doubleClick(at: { x: number; y: number }): Promise<void> {
		const click = [
			{ type: 'pointerDown', button: 0 },
			{ type: 'pointerUp', button: 0 }
		];
		await send('POST', `${this.#url}/actions`, {
			actions: [
				{
					type: 'pointer',
					id: 'mouse',
					parameters: { pointerType: 'mouse' },
					actions: [
						{ type: 'pointerMove', duration: 0, x: Math.round(at.x), y: Math.round(at.y) },
						...click,
						...click
					]
				}
			]
		});
	}

	executeScript<T>(script: string, ...args: unknown[]): Promise<T> {
		return send('POST', `${this.#url}/execute/sync`, { script, args });
	}

	async #find(selector: string): Promise<string> {
		const element = await send<Record<string, string>>('POST', `${this.#url}/element`, {
			using: 'css selector',
			value: selector
		});
		return element[ELEMENT_KEY];
	}
}
