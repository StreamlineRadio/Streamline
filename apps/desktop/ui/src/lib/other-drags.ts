import { isTextField } from './key-capture';

/**
 * Whether WebKitGTK shows files or folders of the file manager, which the host takes. It leaves out
 * the text of a file, also when the file manager offers it, and a link always has text.
 */
const holdsFilesForHost = ({ types }: DataTransfer) =>
	types.includes('text/uri-list') && !types.includes('text/plain');

/**
 * Whether a drop on `target` adds text to it. A webview opens a link that is dropped on a field that
 * takes none.
 */
const takesText = (target: EventTarget | undefined) =>
	target instanceof Element && isTextField(target) && !target.matches(':disabled, [readonly]');

/**
 * Refuses every drag that nothing took, such as a link, an image of a page or text from another
 * program. Without this the webview loads a link that is dropped on the window, and the app is gone.
 * Text fields take the text of other programs, a link too, and what the app itself drags. On Windows
 * it goes after `passFileDragsToHost`, which takes the files. On macOS the host takes them before
 * the page hears of them. Returns the function that stops it.
 */
export function refuseOtherDrags(): () => void {
	const inWebKitGtk = /linux/i.test(navigator.userAgent);
	const stopping = new AbortController();
	let isOwnDrag = false;
	const refuse = (event: DragEvent) => {
		const { dataTransfer } = event;
		if (event.defaultPrevented || !dataTransfer) return;
		if (!isOwnDrag && inWebKitGtk && holdsFilesForHost(dataTransfer)) return;
		// Not `event.target`: for a field in a shadow tree that is the element around the tree.
		const [target] = event.composedPath();
		if (takesText(target) && (isOwnDrag || dataTransfer.types.includes('text/plain'))) return;
		event.preventDefault();
		dataTransfer.dropEffect = 'none';
	};
	const { signal } = stopping;
	const startOwnDrag = (event: DragEvent) => {
		if (event.defaultPrevented) return;
		isOwnDrag = true;
		// On the source itself: when it leaves the page during the drag, its `dragend` never gets to
		// the window.
		const [source] = event.composedPath();
		source?.addEventListener('dragend', () => (isOwnDrag = false), { once: true, signal });
	};
	window.addEventListener('dragstart', startOwnDrag, { signal });
	window.addEventListener('dragenter', refuse, { signal });
	window.addEventListener('dragover', refuse, { signal });
	window.addEventListener('drop', refuse, { signal });
	return () => stopping.abort();
}
