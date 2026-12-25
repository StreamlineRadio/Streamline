/** The web UI of a module that behaves, for `module-ui.e2e.ts`. */

import { greeting } from './greeting.js';

const own = (name: string) => new URL(name, import.meta.url).href;
const style = Object.assign(document.createElement('link'), {
	rel: 'stylesheet',
	href: own('style.css')
});
const icon = Object.assign(document.createElement('img'), { src: own('icon.svg'), alt: '' });
const field = Object.assign(document.createElement('input'), { ariaLabel: 'Name' });
const list = document.createElement('div');
list.id = 'list';
const keys: { code: string; prevented: boolean }[] = [];
let overheard = 'nothing';

new BroadcastChannel('modules').addEventListener('message', ({ data }) => (overheard = data));
window.addEventListener('keydown', ({ code, defaultPrevented }) =>
	keys.push({ code, prevented: defaultPrevented })
);
export function mount(element: HTMLElement): void {
	element.append(greeting(), icon, field, list);
	document.head.append(style);
	setInterval(tellWhatIsShown, 50);
}

function tellWhatIsShown() {
	const shown = {
		text: document.querySelector('h1')!.textContent,
		color: getComputedStyle(document.querySelector('h1')!).color,
		iconWidth: icon.naturalWidth,
		width: window.innerWidth,
		height: window.innerHeight,
		scrolled: document.scrollingElement!.scrollTop,
		field: field.getBoundingClientRect().toJSON(),
		typed: field.value,
		overheard,
		keys
	};
	parent.postMessage({ shown }, '*');
}
