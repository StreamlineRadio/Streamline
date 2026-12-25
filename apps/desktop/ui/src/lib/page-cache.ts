/**
 * Loads this page again when the webview brings it back as the user left it. What the host sent in
 * the meantime is lost, and it sends nothing more to the page that was there, so the page would go
 * on showing what was true then. Returns the function that stops it.
 */
export function reloadWhenBroughtBack(reload = () => location.reload()): () => void {
	const onPageShow = ({ persisted }: PageTransitionEvent) => {
		if (persisted) reload();
	};
	window.addEventListener('pageshow', onPageShow);
	return () => window.removeEventListener('pageshow', onPageShow);
}
