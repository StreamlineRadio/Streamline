const COLORS = ['primary', 'secondary', 'success', 'danger', 'warning', 'info'];
const SHADES = [50, 100, 200, 300, 400, 500, 600, 700, 800, 900, 950];

/** What the UI of a module gets of the theme. Modules use these names, so they only grow in number. */
export const THEME_VARIABLES = COLORS.flatMap((color) =>
	SHADES.map((shade) => `--color-${color}-${shade}`)
);

/** The values by the names of the variables. */
export type Theme = Record<string, string>;

/** The theme that this page has now. */
export function readTheme(): Theme {
	const style = getComputedStyle(document.documentElement);
	return Object.fromEntries(
		THEME_VARIABLES.map((name) => [name, style.getPropertyValue(name).trim()]).filter(
			([, value]) => value
		)
	);
}

/**
 * Hears the new theme whenever an attribute of the page, such as `class` or `style`, gives the
 * variables other values. Returns the function that stops it.
 */
export function onThemeChange(listener: (theme: Theme) => void): () => void {
	let last = JSON.stringify(readTheme());
	const observer = new MutationObserver(() => {
		const theme = readTheme();
		const current = JSON.stringify(theme);
		if (current === last) return;
		last = current;
		listener(theme);
	});
	observer.observe(document.documentElement, { attributes: true });
	return () => observer.disconnect();
}
