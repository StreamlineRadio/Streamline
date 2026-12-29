import type { Dragged } from './file-drop';

/** What the page posts to the host as JSON. The host reads it in `file_drop/webview2.rs`. */
type FileDragMessage =
	| { fileDrag: 'over'; x: number; y: number; dragged: Dragged }
	| { fileDrag: 'left' }
	| { fileDrag: 'dropped'; x: number; y: number; shift: boolean };

/** What WebView2 gives a page. The webviews of Linux and macOS don't have it. */
interface WebView2 {
	postMessage(message: string): void;
	postMessageWithAdditionalObjects(message: string, objects: ArrayLike<File>): void;
}

/** WebView2 when the page runs in it, so on Windows. */
export function webView2(): WebView2 | undefined {
	return (window as Window & { chrome?: { webview?: WebView2 } }).chrome?.webview;
}

/** Whether files or folders are dragged. An image of a web page is a file too, but has HTML. */
const holdsFiles = ({ types }: DataTransfer) =>
	types.includes('Files') && !types.includes('text/html');

/**
 * A string, as wry's own listener fails on any other message, and WebView2 then leaves out the
 * host's listener (tauri-apps/wry#1969). The price is an error of Tauri in the console, as it takes
 * every string for a command.
 */
const asText = (message: FileDragMessage) => JSON.stringify(message);

/**
 * What is dragged, as far as the page can tell before the drop. A file has the type its extension
 * stands for. A folder has none, and neither does a file with an extension Windows doesn't know.
 */
function draggedOf(items: DataTransferItemList): Dragged {
	const types = Array.from(items, (item) => item.type);
	return { files: types.some((type) => type !== ''), folders: types.includes('') };
}

/**
 * Passes the files the user drags over the window and drops on it to the host, on Windows. Tauri's
 * own drag-drop handler blocks HTML5 drag and drop in WebView2, so it is off there and only the page
 * hears of the drag. The page can't see the path of a file, but WebView2 tells it to the host. On
 * Linux and macOS the host hears of the drag itself, and this does nothing. It can go once Tauri
 * has the paths without its handler (tauri-apps/tauri#15861). Returns the function that stops it.
 */
export function passFileDragsToHost(): () => void {
	const webview = webView2();
	if (!webview) return () => {};

	const stopping = new AbortController();
	const onFiles = (
		type: 'dragenter' | 'dragover' | 'dragleave' | 'drop',
		passOn: (event: DragEvent, files: DataTransfer) => void
	) => {
		const listener = (event: DragEvent) => {
			const { dataTransfer } = event;
			if (dataTransfer && holdsFiles(dataTransfer)) passOn(event, dataTransfer);
		};
		window.addEventListener(type, listener, { capture: true, signal: stopping.signal });
	};

	const over = (event: DragEvent, dataTransfer: DataTransfer) => {
		event.preventDefault();
		dataTransfer.dropEffect = 'copy';
		const { clientX: x, clientY: y } = event;
		const dragged = draggedOf(dataTransfer.items);
		webview.postMessage(asText({ fileDrag: 'over', x, y, dragged }));
	};
	// Over another element comes a `dragenter` first. A drop right after one that the page didn't
	// take is refused.
	onFiles('dragenter', over);
	onFiles('dragover', over);
	onFiles('dragleave', (event) => {
		if (event.relatedTarget === null) webview.postMessage(asText({ fileDrag: 'left' }));
	});
	onFiles('drop', (event, { files }) => {
		event.preventDefault();
		const { clientX: x, clientY: y, shiftKey: shift } = event;
		const message = asText({ fileDrag: 'dropped', x, y, shift });
		try {
			webview.postMessageWithAdditionalObjects(message, files);
		} catch (err) {
			// It throws on an object that it can't hand over as a file, and posts nothing.
			console.warn('WebView2 did not take the dropped files', err);
			webview.postMessage(asText({ fileDrag: 'left' }));
		}
	});
	return () => stopping.abort();
}
