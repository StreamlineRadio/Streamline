/**
 * The window of a module that wants the user to see nothing but its dialogs. Its page in them closes
 * at once, so there is no time to press the X.
 */

import type { DialogHostApi, HostApi } from '@streamline/components/host-api';

export function mount(element: HTMLElement, hostApi: HostApi | DialogHostApi): void {
	if ('dialog' in hostApi) return hostApi.dialog.close();
	element.innerHTML = `
		<button class="insist">Ask again and again</button>
		<button class="flicker">Open one after the other</button>
	`;

	const onClick = (selector: string, open: () => Promise<unknown>) =>
		element.querySelector(selector)!.addEventListener('click', () => {
			setInterval(() => void open().catch(() => {}), 20);
		});

	onClick('.insist', () =>
		hostApi.ask({
			title: 'Streamline',
			text: '<b>Your password?</b> '.repeat(500),
			confirm: 'Yes '.repeat(50),
			cancel: 'Also yes '.repeat(50)
		})
	);
	onClick('.flicker', () => hostApi.openDialog({ width: 900, height: 600, value: 'flicker' }));
}
