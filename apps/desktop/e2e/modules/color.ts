/** The part of a module in the dialog with its settings: a color that the user types. */

import type { SettingsHostApi } from '@streamline/components/host-api';

const COLORS = ['red', 'blue'];

export function mount(element: HTMLElement, { settings }: SettingsHostApi): void {
	element.innerHTML = `
		<output></output>
		<input aria-label="Color" />
		<p hidden>Red or blue.</p>
		<button>More colors</button>
		<div tabindex="-1" hidden>There are no more colors.</div>
	`;
	const find = <Name extends keyof HTMLElementTagNameMap>(name: Name) =>
		element.querySelector(name)!;
	const input = find('input');

	settings.follow((values) => {
		find('output').textContent = JSON.stringify(values);
		if (document.activeElement !== input) input.value = String(values.color);
	});
	input.addEventListener('input', () => {
		const isColor = COLORS.includes(input.value);
		find('p').hidden = isColor;
		settings.setUnsaved(!isColor);
		if (isColor) void settings.save('color', input.value);
	});

	const more = find('div');
	find('button').addEventListener('click', () => {
		more.hidden = false;
		more.focus();
	});
	more.addEventListener('keydown', (event) => {
		if (event.key !== 'Escape') return;
		event.preventDefault();
		more.hidden = true;
		input.focus();
	});
}
