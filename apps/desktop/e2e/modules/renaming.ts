/** The page in a dialog of `asking.ts`: the name of a song. */

import type { DialogHostApi } from '@streamline/components/host-api';

export function mount(element: HTMLElement, { dialog }: DialogHostApi): void {
	const { name } = dialog.value as { name: string };
	element.innerHTML = `
		<form>
			<input aria-label="Name" autofocus />
			<button>Save</button>
		</form>
	`;
	const input = element.querySelector('input')!;
	input.value = name;
	input.addEventListener('input', () => dialog.setUnsaved(input.value !== name));
	element.querySelector('form')!.addEventListener('submit', (event) => {
		event.preventDefault();
		dialog.close({ name: input.value });
	});
}
