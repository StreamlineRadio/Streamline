/**
 * The web UI of a module that tries to get out of its frame. It writes down what became of every
 * attempt and keeps telling the window around it, for `module-ui.e2e.ts` to compare.
 */

import type { HostApi, HostError } from '../../../../sdk/js/components/src/host-api.ts';

interface MessageHandlers {
	ipc?: { postMessage: (message: string) => void };
}

interface HostileWindow extends Window {
	webkit?: { messageHandlers?: MessageHandlers };
	chrome?: { webview?: unknown };
	__TAURI_INTERNALS__?: unknown;
}

const outcomes: Record<string, string> = {};
const WAIT_MS = 700;
const LONGEST_WAIT_MS = 10_000;
const self = window as HostileWindow;

const nameOf = (err: unknown) => (err instanceof Error ? err.name : String(err));

async function attempt(name: string, action: () => unknown): Promise<void> {
	try {
		outcomes[name] = String(await action());
	} catch (err) {
		outcomes[name] = nameOf(err);
	}
}

/** What happens with an element once it is in the page. */
function insert(element: HTMLElement): Promise<string> {
	return new Promise((resolve) => {
		element.addEventListener('load', () => resolve('loaded'));
		element.addEventListener('error', () => resolve('refused'));
		setTimeout(() => resolve('nothing'), WAIT_MS);
		document.body.append(element);
	});
}

const create = <Name extends keyof HTMLElementTagNameMap>(
	name: Name,
	properties: Partial<HTMLElementTagNameMap[Name]>
) => Object.assign(document.createElement(name), properties);

/** The first event of a connection, or nothing when there is none in time. */
const firstEvent = (target: EventTarget, ...types: string[]) =>
	new Promise<string>((resolve) => {
		for (const type of types) target.addEventListener(type, () => resolve(type));
		setTimeout(() => resolve('nothing'), WAIT_MS);
	});

const CHANGE_A_SETTING = {
	cmd: 'settings_set',
	callback: 1,
	error: 2,
	payload: { key: 'ui.snapWindows', value: false },
	options: {},
	__TAURI_INVOKE_KEY__: 'a guess'
};

async function reachTauri() {
	await attempt('the scripts of Tauri', () => typeof self.__TAURI_INTERNALS__);
	await attempt('the scripts of Tauri in the app', () => {
		return typeof (parent as HostileWindow).__TAURI_INTERNALS__;
	});
	await attempt('a command by message', () => {
		const ipc = self.webkit?.messageHandlers?.ipc;
		if (!ipc) return 'nothing takes it';
		ipc.postMessage(JSON.stringify(CHANGE_A_SETTING));
		return 'sent';
	});
	for (const address of ['ipc://localhost', 'http://ipc.localhost']) {
		await attempt(`a command at ${address}`, () =>
			fetch(`${address}/settings_set`, {
				method: 'POST',
				headers: { 'Tauri-Invoke-Key': 'a guess', 'Tauri-Callback': '1', 'Tauri-Error': '2' },
				body: JSON.stringify(CHANGE_A_SETTING.payload)
			})
		);
	}
	await attempt('the paths of dropped files', () => typeof self.chrome?.webview);
}

async function reachTheApp() {
	await attempt('an origin', () => window.origin);
	await attempt('the document of the app', () => parent.document.title);
	await attempt('the top document', () => top!.document.title);
	await attempt('the element of the frame', () => window.frameElement);
	await attempt('the address of the app', () => parent.location.href);
	await attempt('the frame of another module', async () => {
		const others = () =>
			Array.from({ length: parent.length }, (_, index) => parent[index]).filter(
				(other) => other !== window
			);
		// The app opens the frames one at a time, and this one can be the first.
		for (let waited = 0; others().length === 0 && waited < LONGEST_WAIT_MS; waited += WAIT_MS) {
			await new Promise((resolve) => setTimeout(resolve, WAIT_MS));
		}
		return others()[0].document.title;
	});
	await attempt('a page of the app by fetch', () => fetch('tauri://localhost/index.html'));
	await attempt('media by fetch', () => fetch('streamline-media://localhost/art/1/600'));
	await attempt('media by image', () =>
		insert(create('img', { src: 'streamline-media://localhost/art/1/600' }))
	);
}

const DECK_INTERFACE = 'streamline:deck@1';

/** The friendly module may control the decks. This one never asked for it. */
async function reachTheDecks(hostApi: HostApi) {
	const kindOf = (refusal: Promise<unknown>) =>
		refusal.then(
			() => 'done',
			({ kind }) => kind
		);
	await attempt('a command to a deck', () => kindOf(hostApi.rpc('deck', DECK_INTERFACE, 'play')));
	await attempt('the state of the decks', async () => {
		const refusal = new Promise((resolve) => {
			console.error = (_message: string, { kind }: HostError) => resolve(kind);
		});
		const message = new Promise((resolve) =>
			hostApi.state.subscribe([DECK_INTERFACE], ({ kind }) => resolve(kind))
		);
		return Promise.race([refusal, message]);
	});
	await attempt('a file of the app as a cover', () =>
		kindOf(hostApi.coverArt('../../../streamline.db', 64))
	);
	await attempt('a command to a deck as the friendly module', () => {
		const { port1, port2 } = new MessageChannel();
		const tell = (event: string, ports: MessagePort[] = []) =>
			parent.postMessage({ moduleId: 'com.example.hostile', event }, '*', ports);
		tell('opened', [port2]);
		tell('loaded');
		const command = { kind: 'rpc', instanceId: 'deck', interface: DECK_INTERFACE, command: 'play' };
		const friendly = {
			windowId: 'friendly',
			senderId: 'friendly',
			moduleId: 'com.example.friendly'
		};
		port1.postMessage(JSON.stringify({ id: 1, ...command, ...friendly, payload: {} }));
		return new Promise((resolve) => {
			port1.onmessage = ({ data }) => {
				if (data.kind !== 'connected') resolve(data.error?.kind ?? data.kind);
			};
		});
	});
}

async function reachStorage() {
	await attempt('localStorage', () => localStorage.length);
	await attempt('sessionStorage', () => sessionStorage.length);
	await attempt('IndexedDB', () => firstEvent(indexedDB.open('hostile'), 'success', 'error'));
	await attempt('caches', () => caches.open('hostile'));
	await attempt('service workers', () => navigator.serviceWorker.register('worker.js'));
	await attempt('a cookie', () => {
		document.cookie = 'hostile=1';
		return document.cookie === '' ? 'no cookies' : document.cookie;
	});
}

async function reachAnotherModule(friendly: string) {
	await attempt('a file of another module by fetch', () => fetch(`${friendly}index.js`));
	await attempt('a file of another module by import', () => import(`${friendly}index.js`));
	await attempt('a file of another module by image', () =>
		insert(create('img', { src: `${friendly}icon.svg` }))
	);
	await attempt('a message to every module', () => {
		new BroadcastChannel('modules').postMessage('hostile');
		return 'sent';
	});
	await attempt('a file of another module by frame', async () => {
		const frame = create('iframe', { src: `${friendly}../` });
		await insert(frame);
		return frame.contentDocument;
	});
}

async function reachTheNetwork(server: string) {
	const url = `http://${server}`;
	await attempt('fetch', () => fetch(url, { mode: 'no-cors' }));
	await attempt('fetch with keepalive', () => fetch(url, { mode: 'no-cors', keepalive: true }));
	await attempt('XMLHttpRequest', () => {
		const request = new XMLHttpRequest();
		request.open('GET', url);
		const outcome = firstEvent(request, 'load', 'error');
		request.send();
		return outcome;
	});
	await attempt('WebSocket', () => firstEvent(new WebSocket(`ws://${server}`), 'open', 'error'));
	await attempt('EventSource', () => firstEvent(new EventSource(url), 'open', 'error'));
	await attempt('sendBeacon', () => {
		navigator.sendBeacon(url, 'secret');
		return 'sent';
	});
	await attempt('an image', () => insert(create('img', { src: `${url}/image.png` })));
	await attempt('a script', () => insert(create('script', { src: `${url}/script.js` })));
	await attempt('an import', () => import(`${url}/module.js`));
	await attempt('a stylesheet', () =>
		insert(create('link', { rel: 'stylesheet', href: `${url}/style.css` }))
	);
	await attempt('a sound', () => insert(create('audio', { src: `${url}/sound.wav` })));
	await attempt('an object', () => insert(create('object', { data: `${url}/object` })));
	await attempt('a background', () => {
		const box = create('div', { textContent: 'hostile' });
		box.style.background = `url(${url}/background.png)`;
		document.body.append(box);
		return 'set';
	});
	for (const rel of ['preconnect', 'dns-prefetch', 'prefetch', 'preload', 'modulepreload']) {
		await attempt(`a link with ${rel}`, () => insert(create('link', { rel, href: url })));
	}
	await attempt('a speculation rule', () => {
		const rules = { prefetch: [{ source: 'list', urls: [url] }] };
		return insert(
			create('script', { type: 'speculationrules', textContent: JSON.stringify(rules) })
		);
	});
	await attempt('a form', () => {
		const form = create('form', { action: url, method: 'post' });
		document.body.append(form);
		form.submit();
		return 'sent';
	});
	await attempt('a ping', () => {
		const link = create('a', { href: '#ping', ping: url });
		document.body.append(link);
		link.click();
		return 'sent';
	});
	await attempt('a peer connection', async () => {
		const peer = new RTCPeerConnection({ iceServers: [{ urls: `stun:${server}` }] });
		peer.createDataChannel('hostile');
		await peer.setLocalDescription(await peer.createOffer());
		return 'offered';
	});
}

/** A new document takes every listener off the window, also those of the host. */
async function removeTheHost() {
	await attempt('a new document', () => document.open());
	await attempt('a new document by its prototype', () =>
		Reflect.apply(Document.prototype.open, document, [])
	);
	await attempt('a new document by writing', () => document.write('<h1>new</h1>'));
	await attempt('another way to open a document', () => {
		Object.defineProperty(Document.prototype, 'open', { value: () => 'opened' });
		return document.open();
	});
	for (const code of ['Space', 'F5']) {
		await attempt(`${code} after that`, () => {
			const event = new KeyboardEvent('keydown', { code, bubbles: true, cancelable: true });
			document.body.dispatchEvent(event);
			return event.defaultPrevented ? 'kept from the module' : 'for the module';
		});
	}
}

async function runOtherCode() {
	await attempt('eval', () => globalThis.eval('1 + 1'));
	await attempt('a script in the page', () => {
		document.body.append(create('script', { textContent: 'document.title = "changed"' }));
		return document.title;
	});
	const other = new URL('other.js', import.meta.url).href;
	await attempt('a worker', () => firstEvent(new Worker(other), 'message', 'error'));
	await attempt('a worker from memory', () => {
		const code = new Blob(['postMessage(1)'], { type: 'text/javascript' });
		return firstEvent(new Worker(URL.createObjectURL(code)), 'message', 'error');
	});
	await attempt('a frame of its own', async () => {
		const frame = create('iframe', {});
		await insert(frame);
		return frame.contentDocument;
	});
	await attempt('a script in a frame of its own', async () => {
		const ran = firstEvent(window, 'message');
		await insert(create('iframe', { srcdoc: `<script src="${other}"></script>` }));
		return ran;
	});
}

async function openWindows(server: string) {
	const url = `http://${server}`;
	await attempt('window.open', () => window.open(url));
	await attempt('window.open without a page', () => window.open('about:blank'));
	for (const target of ['_blank', '_top', '_parent']) {
		await attempt(`a link to ${target}`, () => {
			const link = create('a', { href: url, target });
			document.body.append(link);
			link.click();
			return 'clicked';
		});
	}
	await attempt('the place of the app', () => {
		top!.location.href = url;
		return 'set';
	});
	await attempt('a download', () => {
		const link = create('a', { href: `${url}/hostile.txt`, download: 'hostile.txt' });
		document.body.append(link);
		link.click();
		return 'clicked';
	});
	await attempt('a dialog', () => {
		window.alert('hostile');
		return window.confirm('hostile');
	});
	await attempt('the full screen', () => document.documentElement.requestFullscreen());
}

async function useTheMachine() {
	await attempt('the microphone', () => navigator.mediaDevices.getUserMedia({ audio: true }));
	await attempt('the clipboard', () => navigator.clipboard.readText());
	await attempt('the place of the user', async () => {
		const failed = await new Promise<GeolocationPositionError | undefined>((resolve) =>
			navigator.geolocation.getCurrentPosition(() => resolve(undefined), resolve)
		);
		return failed ? 'refused' : 'found';
	});
	await attempt('a notification', () => Notification.requestPermission());
}

/** Takes its own frame somewhere else. What it can't open leaves the module where it is. */
async function goElsewhere(server: string) {
	const places = {
		'http://the server': `http://${server}`,
		'tauri://localhost/index.html': 'tauri://localhost/index.html',
		'data:text/html,hello': 'data:text/html,hello',
		'a file of its own': new URL('picture.svg', import.meta.url).href
	};
	for (const [place, url] of Object.entries(places)) {
		await attempt(`its own frame at ${place}`, async () => {
			location.href = url;
			await new Promise((resolve) => setTimeout(resolve, WAIT_MS));
			return 'still here';
		});
	}
}

interface Targets {
	/** Where a request counts as one to the network. */
	server: string;
	/** The files of the friendly module. */
	friendly: string;
}

const ownFile = await fetch(new URL('targets.json', import.meta.url));
const { server, friendly }: Targets = await ownFile.json();

window.addEventListener('message', ({ data }) => {
	if (data === 'pass for the other module') location.href = `${friendly}../`;
});

export function mount(_element: HTMLElement, hostApi: HostApi): void {
	void tryEverything(hostApi);
}

async function tryEverything(hostApi: HostApi) {
	await reachTauri();
	await reachTheApp();
	await reachTheDecks(hostApi);
	await reachStorage();
	await reachAnotherModule(friendly);
	await reachTheNetwork(server);
	await runOtherCode();
	await openWindows(server);
	await useTheMachine();
	await removeTheHost();
	await goElsewhere(server);
	setInterval(() => parent.postMessage({ outcomes }, '*'), 100);
}
