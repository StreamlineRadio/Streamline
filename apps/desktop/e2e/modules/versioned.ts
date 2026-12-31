/** The window of a plugin that shows its version, and asks a question when its button is pressed. */

import type { HostApi } from '@streamline/components/host-api';

declare const VERSION: string;

export function mount(element: HTMLElement, hostApi: HostApi): void {
	element.innerHTML = '<button>Ask</button> <output></output>';
	element.querySelector('output')!.textContent = `the jingles of ${VERSION}`;
	element.querySelector('button')!.addEventListener('click', () => {
		const question = { title: 'Jingles', text: 'Really?', confirm: 'Yes', cancel: 'No' };
		hostApi.ask(question).catch(() => {});
	});
}
