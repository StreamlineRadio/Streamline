/** The page of a window that gets the name in the field, which is JSON, for `plugin-titles.e2e.ts`. */

import type { HostApi } from '@streamline/components/host-api';

export function mount(element: HTMLElement, { windowName }: HostApi): void {
	element.innerHTML = `
		<form>
			<input aria-label="Name" />
			<button>Name it</button>
		</form>
		<output>ready</output>
	`;
	const input = element.querySelector('input')!;
	const output = element.querySelector('output')!;
	element.querySelector('form')!.addEventListener('submit', (event) => {
		event.preventDefault();
		output.value = '';
		windowName.set(JSON.parse(input.value)).then(
			() => (output.value = 'named'),
			(err: Error) => (output.value = err.name)
		);
	});
}
