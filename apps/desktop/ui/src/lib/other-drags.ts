import { webView2 } from './webview2-file-drag';

/**
 * Whether WebKitGTK shows files or folders of the file manager, which the host takes. It leaves out
 * the text of a file, also when the file manager offers it, and a link always has text.
 */
const holdsFilesForHost = ({ types }: DataTransfer) =>
	types.includes('text/uri-list') && !types.includes('text/plain');

/**
 * Refuses every drag that nothing took, such as a link, an image of a page or text from another
 * program. Without this the webview loads a link that is dropped on the window, and the app is gone.
 * Text of the app itself can still be moved into a text field. On Windows it goes after
 * `passFileDragsToHost`, which takes the files. Returns the function that stops it.
 */
export function refuseOtherDrags(): () => void {
	const hostHearsOfFiles = !webView2();
	const stopping = new AbortController();
	let isOwnDrag = false;
	const refuse = (event: DragEvent) => {
		const { dataTransfer, target } = event;
		if (event.defaultPrevented || !dataTransfer) return;
		if (hostHearsOfFiles && holdsFilesForHost(dataTransfer)) return;
		if (isOwnDrag && target instanceof Element && target.closest('input, textarea')) return;
		event.preventDefault();
		dataTransfer.dropEffect = 'none';
	};
	const { signal } = stopping;
	window.addEventListener('dragstart', () => (isOwnDrag = true), { signal });
	window.addEventListener('dragend', () => (isOwnDrag = false), { signal });
	window.addEventListener('dragenter', refuse, { signal });
	window.addEventListener('dragover', refuse, { signal });
	window.addEventListener('drop', refuse, { signal });
	return () => stopping.abort();
}
