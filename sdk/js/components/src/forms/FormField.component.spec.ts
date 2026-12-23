import { describe, it, expect } from 'vitest';
import { render } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import FormField from './FormField.svelte';

const childrenSnippet = createRawSnippet(() => ({ render: () => '<input type="text" />' }));

describe('FormField', () => {
	it('renders label text', () => {
		const { getByText } = render(FormField, { label: 'Server URL', children: childrenSnippet });
		expect(getByText('Server URL')).toBeTruthy();
	});

	it('renders children snippet', () => {
		const { container } = render(FormField, { label: 'L', children: childrenSnippet });
		expect(container.querySelector('input')).toBeTruthy();
	});

	it('shows the error beside the label', () => {
		const { getByText } = render(FormField, {
			label: 'L',
			error: 'The port is missing',
			children: childrenSnippet
		});
		expect(getByText('The port is missing')).toBeTruthy();
		expect(getByText('The port is missing').previousElementSibling).toHaveTextContent('L');
	});

	it('keeps a slot for the error, empty until there is one, and the full error as its title', async () => {
		const { container, rerender } = render(FormField, { label: 'L', children: childrenSnippet });
		const slot = container.querySelector('[data-slot="error"]');

		expect(slot?.textContent?.trim()).toBe('');
		expect(slot).not.toHaveAttribute('title');
		await rerender({ error: 'A message that does not fit on the line' });

		expect(container.querySelector('[data-slot="error"]')).toBe(slot);
		expect(slot).toHaveAttribute('title', 'A message that does not fit on the line');
	});

	it.each([undefined, 'start', 'end'] as const)(
		'lets the text of the error be selected, and not the label, with the error below at: %s',
		(errorBelow) => {
			const { getByText } = render(FormField, {
				label: 'Server URL',
				error: 'The port is missing',
				errorBelow,
				children: childrenSnippet
			});

			expect(getByText('The port is missing')).toHaveClass('select-text');
			expect(getByText('Server URL')).not.toHaveClass('select-text');
		}
	);

	it('keeps the slot after the control when the error goes below it', () => {
		const { container } = render(FormField, {
			label: 'Port',
			error: 'Enter a port from 1 to 65535.',
			errorBelow: 'end',
			children: childrenSnippet
		});

		const slots = container.querySelectorAll('[data-slot="error"]');
		expect(slots).toHaveLength(1);
		expect(slots[0]).toHaveTextContent('Enter a port from 1 to 65535.');
		expect(slots[0]?.previousElementSibling).toBe(container.querySelector('input'));
	});
});
