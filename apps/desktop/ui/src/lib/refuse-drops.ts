import { isTextField } from './key-capture';

/**
 * Refuses what the user drags over this window and nothing in it takes. A webview opens a link that
 * is dropped on a page in the place of that page, unless the page takes it. A text field still gets
 * the text that is dropped in it. Files are not for the page: the host takes them, and on Linux it
 * hears of no drop that the page refuses. Returns the function that stops it.
 */
export function refuseDrops(): () => void {
	const stopping = new AbortController();
	const refuse = (event: DragEvent) => {
		const { dataTransfer, target } = event;
		if (event.defaultPrevented || isTextField(target)) return;
		if (!dataTransfer || dataTransfer.types.includes('Files')) return;
		event.preventDefault();
		dataTransfer.dropEffect = 'none';
	};
	for (const type of ['dragenter', 'dragover', 'drop'] as const) {
		window.addEventListener(type, refuse, { signal: stopping.signal });
	}
	return () => stopping.abort();
}
