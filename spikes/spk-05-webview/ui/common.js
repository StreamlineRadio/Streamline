// Key capture, drag and drop and test-control wiring shared by the main and pop-out windows.

const { invoke } = window.__TAURI__.core;
// The global event.listen() also receives events emitted to other windows' labels; the
// window-scoped listen() only gets events for this window.
const currentWindow = window.__TAURI__.webviewWindow.getCurrentWebviewWindow();

export const logEvent = (event) => invoke('log_event', { event }).catch(() => {});

const describeTarget = (target) => {
	if (!(target instanceof Element)) return String(target);
	return target.id ? `${target.tagName.toLowerCase()}#${target.id}` : target.tagName.toLowerCase();
};

const isEditable = (target) =>
	target instanceof HTMLElement &&
	(target.isContentEditable ||
		target.tagName === 'TEXTAREA' ||
		(target.tagName === 'INPUT' &&
			!['button', 'checkbox', 'radio', 'range', 'submit'].includes(target.type)));

const FUNCTION_KEY = /^F([1-9]|1[0-9]|2[0-4])$/;

// 'observe' logs keys only. 'capture' is the candidate HK-01 policy: F-keys always, Space
// only outside text fields.
let keyPolicy = 'observe';

const onKey = (event) => {
	const editable = isEditable(event.target);
	let prevented = false;
	if (event.type === 'keydown' && keyPolicy === 'capture') {
		if (FUNCTION_KEY.test(event.key) || (event.code === 'Space' && !editable)) {
			event.preventDefault();
			prevented = true;
		}
	}
	logEvent({
		type: event.type,
		key: event.key,
		code: event.code,
		ctrl: event.ctrlKey,
		target: describeTarget(event.target),
		editable,
		repeat: event.repeat,
		policy: keyPolicy,
		prevented
	});
};

export const installKeyLogging = () => {
	window.addEventListener('keydown', onKey, true);
	window.addEventListener('keyup', onKey, true);
};

export const installDragSources = (elements) => {
	for (const element of elements) {
		element.addEventListener('dragstart', (event) => {
			const songId = element.dataset.songId;
			event.dataTransfer.setData(
				'application/x-streamline-song',
				JSON.stringify({ songId, from: document.title })
			);
			event.dataTransfer.setData('text/plain', `streamline-song:${songId}`);
			event.dataTransfer.effectAllowed = 'copyMove';
			logEvent({ type: 'dragstart', songId });
		});
		element.addEventListener('dragend', (event) => {
			logEvent({ type: 'dragend', dropEffect: event.dataTransfer.dropEffect });
		});
	}
};

export const installDropZone = (zone) => {
	let enterLogged = false;
	zone.addEventListener('dragenter', (event) => {
		event.preventDefault();
		if (!enterLogged) {
			logEvent({ type: 'dragenter', zone: zone.id, types: [...event.dataTransfer.types] });
			enterLogged = true;
		}
	});
	zone.addEventListener('dragover', (event) => {
		event.preventDefault();
		event.dataTransfer.dropEffect = 'copy';
	});
	zone.addEventListener('dragleave', () => {
		enterLogged = false;
	});
	zone.addEventListener('drop', (event) => {
		event.preventDefault();
		enterLogged = false;
		const types = [...event.dataTransfer.types];
		const song = event.dataTransfer.getData('application/x-streamline-song');
		const text = event.dataTransfer.getData('text/plain');
		const files = [...event.dataTransfer.files].map((file) => file.name);
		zone.textContent = `dropped: ${song || text || files.join(', ') || '(nothing)'}`;
		logEvent({ type: 'drop', zone: zone.id, types, song, text, files });
	});
};

const rectOf = (selector) => {
	const element = document.querySelector(selector);
	if (!element) return null;
	const rect = element.getBoundingClientRect();
	return {
		x: Math.round(rect.x),
		y: Math.round(rect.y),
		width: Math.round(rect.width),
		height: Math.round(rect.height)
	};
};

export const installControl = (handlers = {}) =>
	currentWindow.listen('control', async ({ payload }) => {
		const { action } = payload;
		if (action === 'focus') {
			const element = document.querySelector(payload.selector);
			element?.focus();
			logEvent({ type: 'focused', selector: payload.selector, active: describeTarget(document.activeElement) });
		} else if (action === 'blur') {
			document.activeElement?.blur();
			logEvent({ type: 'blurred', active: describeTarget(document.activeElement) });
		} else if (action === 'policy') {
			keyPolicy = payload.value;
			logEvent({ type: 'policy', value: keyPolicy });
		} else if (action === 'read') {
			const element = document.querySelector(payload.selector);
			logEvent({ type: 'value', selector: payload.selector, value: element?.value });
		} else if (action === 'clear') {
			const element = document.querySelector(payload.selector);
			if (element) element.value = '';
			logEvent({ type: 'cleared', selector: payload.selector });
		} else if (action === 'rects') {
			logEvent({
				type: 'rects',
				devicePixelRatio: window.devicePixelRatio,
				rects: Object.fromEntries(payload.selectors.map((selector) => [selector, rectOf(selector)]))
			});
		} else if (handlers[action]) {
			await handlers[action](payload);
		}
	});
