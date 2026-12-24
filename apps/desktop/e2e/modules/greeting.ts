/** A second file of the friendly module: its first one imports it by its place in the package. */
export function greeting(): HTMLElement {
	return Object.assign(document.createElement('h1'), { textContent: 'Grüße from a module' });
}
