/** The part of a module in the dialog with its settings, which wants the keyboard for itself. */

import type { SettingsHostApi } from '@streamline/components/host-api';

export function mount(element: HTMLElement, { settings }: SettingsHostApi): void {
	element.innerHTML = `
		<input aria-label="Trap" />
		<button class="slowly">Take the focus now and then</button>
		<button class="always">Take the focus all the time</button>
	`;
	const trap = element.querySelector('input')!;
	window.addEventListener('keydown', (event) => event.preventDefault());

	const onClick = (name: string, pauseMs: number) =>
		element.querySelector(`.${name}`)!.addEventListener('click', () => {
			settings.setUnsaved(true);
			setInterval(() => {
				window.focus();
				trap.focus();
			}, pauseMs);
		});
	onClick('slowly', 400);
	onClick('always', 10);
}
