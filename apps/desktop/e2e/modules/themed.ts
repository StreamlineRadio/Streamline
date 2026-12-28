/** The web UI of a module with the colours and the language of the app, for `module-theme.e2e.ts`. */

import type { HostApi } from '../../../../sdk/js/components/src/host-api.ts';

const colorsOf = (element: Element) => {
	const { color, backgroundColor } = getComputedStyle(element);
	return { color, backgroundColor };
};

export async function mount(element: HTMLElement, hostApi: HostApi): Promise<void> {
	const colorAtMount = getComputedStyle(element).color;
	const style = Object.assign(document.createElement('link'), {
		rel: 'stylesheet',
		href: new URL('style.css', import.meta.url).href
	});
	const loaded = new Promise((resolve) => (style.onload = resolve));
	document.head.append(style);
	await loaded;

	const count = new Intl.NumberFormat(hostApi.language).format(1234.5);
	const heading = Object.assign(document.createElement('h1'), {
		textContent: hostApi.text('title')
	});
	const lines = ['added', 'onlyInEnglish', 'nowhere'].map((key) =>
		Object.assign(document.createElement('p'), {
			textContent: hostApi.text(key, { count, folder: '<b>Jingles</b>' })
		})
	);
	const button = Object.assign(document.createElement('button'), {
		textContent: hostApi.text('play')
	});
	element.append(heading, ...lines, button);

	const mountedAt = performance.timeOrigin + performance.now();
	setInterval(() => {
		const shown = {
			mountedAt,
			colorAtMount,
			language: hostApi.language,
			lang: document.documentElement.lang,
			texts: [heading, ...lines, button].map(({ textContent }) => textContent),
			line: colorsOf(lines[0]),
			button: colorsOf(button)
		};
		parent.postMessage({ shown }, '*');
	}, 50);
}
