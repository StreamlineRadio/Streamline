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

const songPayload = (element) => ({ songId: element.dataset.songId, from: document.title });

const pointerDropAt = (x, y, song, from) => {
	const zone = document.elementFromPoint(x, y)?.closest('.drop-zone');
	if (zone) zone.textContent = `dropped: ${JSON.stringify(song)}`;
	logEvent({ type: 'pointer-drop', zone: zone?.id ?? null, song, from });
};

// In-app drag without HTML5 drag and drop: nothing goes through the OS drag session, so
// Tauri's native drop handler never sees it. A drop outside this window goes to Rust, which
// finds the window under the cursor.
const installPointerDrag = (element) => {
	element.draggable = false;
	// Without these, moving the pointer drags the text selection as a native HTML5 drag.
	element.addEventListener('dragstart', (event) => event.preventDefault());
	element.addEventListener('pointerdown', (downEvent) => {
		if (downEvent.button !== 0) return;
		downEvent.preventDefault();
		element.setPointerCapture(downEvent.pointerId);
		let dragging = false;
		const onMove = (moveEvent) => {
			const distance = Math.hypot(
				moveEvent.clientX - downEvent.clientX,
				moveEvent.clientY - downEvent.clientY
			);
			if (!dragging && distance > 4) {
				dragging = true;
				logEvent({ type: 'pointer-dragstart', songId: element.dataset.songId });
			}
		};
		const onEnd = (endEvent) => {
			element.removeEventListener('pointermove', onMove);
			element.removeEventListener('pointerup', onEnd);
			element.removeEventListener('pointercancel', onEnd);
			if (endEvent.type === 'pointercancel') {
				logEvent({ type: 'pointercancel', songId: element.dataset.songId });
				return;
			}
			if (!dragging) return;
			const song = songPayload(element);
			const inside =
				endEvent.clientX >= 0 &&
				endEvent.clientY >= 0 &&
				endEvent.clientX < window.innerWidth &&
				endEvent.clientY < window.innerHeight;
			if (inside) pointerDropAt(endEvent.clientX, endEvent.clientY, song, currentWindow.label);
			else invoke('pointer_drop_outside', { song });
		};
		element.addEventListener('pointermove', onMove);
		element.addEventListener('pointerup', onEnd);
		element.addEventListener('pointercancel', onEnd);
	});
};

export const installPointerDropTarget = () =>
	currentWindow.listen('pointer-drop', ({ payload }) => {
		pointerDropAt(payload.x, payload.y, payload.song, payload.from);
	});

// Tauri's drag-drop event: file-manager drops with paths, only while the native handler is on.
export const installNativeDropLogging = () => {
	let overLogged = false;
	return window.__TAURI__.webview.getCurrentWebview().onDragDropEvent(({ payload }) => {
		if (payload.type === 'over') {
			if (overLogged) return;
			overLogged = true;
		} else {
			overLogged = false;
		}
		let zone;
		if (payload.position) {
			const ratio = window.devicePixelRatio;
			zone = document
				.elementFromPoint(payload.position.x / ratio, payload.position.y / ratio)
				?.closest('.drop-zone')?.id;
		}
		logEvent({ type: `native-${payload.type}`, paths: payload.paths, zone: zone ?? null });
	});
};

export const installDragSources = (elements, mode) => {
	for (const element of elements) {
		if (mode === 'pointer') {
			installPointerDrag(element);
			continue;
		}
		element.addEventListener('dragstart', (event) => {
			const songId = element.dataset.songId;
			event.dataTransfer.setData(
				'application/x-streamline-song',
				JSON.stringify(songPayload(element))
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
		const uriList = event.dataTransfer.getData('text/uri-list');
		const files = [...event.dataTransfer.files].map((file) => ({
			name: file.name,
			size: file.size,
			type: file.type
		}));
		zone.textContent = `dropped: ${song || text || files.map((file) => file.name).join(', ') || '(nothing)'}`;
		logEvent({ type: 'drop', zone: zone.id, types, song, text, uriList, files });
		sendDroppedFilesToWebView2(event.dataTransfer, zone.id);
	});
};

// WebView2 only: File objects carry no path in the page, but the host gets one per file
// through postMessageWithAdditionalObjects (ICoreWebView2File). Folders are tried both as
// File and as FileSystemHandle.
const sendDroppedFilesToWebView2 = (dataTransfer, zoneId) => {
	const webview2 = window.chrome?.webview;
	if (!webview2?.postMessageWithAdditionalObjects || dataTransfer.files.length === 0) return;
	webview2.postMessageWithAdditionalObjects(`spk05-drop-files:${zoneId}`, dataTransfer.files);
	const handlePromises = [...dataTransfer.items]
		.filter((item) => item.kind === 'file' && item.getAsFileSystemHandle)
		.map((item) => item.getAsFileSystemHandle());
	Promise.all(handlePromises)
		.then((handles) => {
			webview2.postMessageWithAdditionalObjects(`spk05-drop-handles:${zoneId}`, handles);
		})
		.catch((err) => logEvent({ type: 'drop-handles-error', message: String(err) }));
};

// Without this, a file dropped outside a drop zone makes the webview navigate to it.
export const preventDropNavigation = () => {
	document.addEventListener('dragover', (event) => event.preventDefault());
	document.addEventListener('drop', (event) => event.preventDefault());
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
			logEvent({
				type: 'focused',
				selector: payload.selector,
				active: describeTarget(document.activeElement)
			});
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
