/** The window of a module that opens dialogs: a question, and one with the page of `renaming.ts`. */

import type { HostApi, HostError } from '@streamline/components/host-api';

export function mount(element: HTMLElement, hostApi: HostApi): void {
	element.innerHTML = `
		<p>Intro</p>
		<button class="rename">Rename</button>
		<button class="delete">Delete</button>
		<button class="chain">Rename, then delete</button>
		<button class="next">Delete, then rename</button>
		<button class="both">Two at once</button>
		<button class="later">In a second</button>
		<output></output>
	`;
	const name = element.querySelector('p')!;
	const output = element.querySelector('output')!;

	const rename = () =>
		hostApi.openDialog({
			title: 'Rename',
			width: 320,
			height: 120,
			value: { name: name.textContent }
		});
	const remove = () =>
		hostApi.ask({
			title: 'Delete',
			text: `Delete "${name.textContent}"?`,
			confirm: 'Delete',
			cancel: 'Keep',
			destructive: true
		});

	const says = (work: Promise<unknown>) =>
		work.then(
			(answer) => (answer === undefined ? 'nothing' : JSON.stringify(answer)),
			({ kind }: HostError) => kind
		);
	const onClick = (selector: string, action: () => Promise<string>) =>
		element.querySelector(selector)!.addEventListener('click', async () => {
			output.textContent = '';
			output.textContent = await action();
		});

	onClick('.rename', () => says(rename()));
	onClick('.delete', () => says(remove()));
	onClick('.chain', async () => `${await says(rename())}, ${await says(remove())}`);
	onClick('.next', async () => `${await says(remove())}, ${await says(rename())}`);
	onClick('.both', async () => {
		const [first, second] = [says(rename()), says(remove())];
		output.textContent = await second;
		return first;
	});
	onClick('.later', async () => {
		await new Promise((resolve) => setTimeout(resolve, 1000));
		return says(remove());
	});
}
