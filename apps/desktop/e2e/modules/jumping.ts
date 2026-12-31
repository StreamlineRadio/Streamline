/** A page of a module with parts that come, go and change length, and a dialog that takes all it can. */

const LINES = 60;

export function mount(element: HTMLElement): void {
	element.innerHTML = `
		<button class="show">Show</button>
		<button class="lengthen">Lengthen</button>
		<button class="hide">Hide</button>
		<button class="cover">Cover</button>
		<div class="parts"></div>
		<dialog style="width: 5000px; height: 5000px; max-width: none; max-height: none">
			The whole screen
		</dialog>
	`;
	const parts = element.querySelector<HTMLElement>('.parts')!;
	const onClick = (name: string, action: () => void) =>
		element.querySelector(`.${name}`)!.addEventListener('click', action);

	onClick('show', () => {
		const line = '<p>A part that was not there</p>';
		parts.innerHTML = line.repeat(LINES);
	});
	onClick('lengthen', () => {
		parts.textContent = 'averylongword'.repeat(LINES);
	});
	onClick('hide', () => parts.replaceChildren());
	onClick('cover', () => element.querySelector('dialog')!.showModal());
}
