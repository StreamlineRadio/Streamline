import { describe, it, expect, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/svelte';
import { tick } from 'svelte';

import ComboField from './ComboField.svelte';

describe('ComboField', () => {
	it('renders label and input', () => {
		const { getByText, container } = render(ComboField, {
			label: 'Bitrate',
			value: 128,
			options: [64, 128, 256]
		});
		expect(getByText('Bitrate')).toBeTruthy();
		expect(container.querySelector('input')).toBeTruthy();
	});

	it('shows current value in input', () => {
		const { container } = render(ComboField, { label: 'L', value: 256, options: [128, 256] });
		expect((container.querySelector('input') as HTMLInputElement).value).toBe('256');
	});

	it('renders suffix when provided', () => {
		const { getByText } = render(ComboField, {
			label: 'L',
			value: 128,
			options: [128],
			suffix: 'kbps'
		});
		expect(getByText('kbps')).toBeTruthy();
	});

	it('opens dropdown on focus', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128, 256] });
		await fireEvent.focus(container.querySelector('input')!);
		await tick();
		expect(container.querySelectorAll('button[type="button"]').length).toBeGreaterThan(1);
	});

	it('selects option on click and closes dropdown', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128, 256] });
		await fireEvent.focus(container.querySelector('input')!);
		await tick();
		const optionButtons = container.querySelectorAll(
			'div.absolute button'
		) as NodeListOf<HTMLButtonElement>;
		await fireEvent.click(optionButtons[0]);
		await tick();
		expect((container.querySelector('input') as HTMLInputElement).value).toBe('64');
	});

	it.each([
		['with the mouse, which leaves the focus on the field', false],
		['with the keyboard, from the option that has the focus', true]
	])('keeps the focus on the field when an option is picked %s', async (_case, fromOption) => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128, 256] });
		const input = container.querySelector('input')!;
		input.focus();
		await tick();
		const option = container.querySelector<HTMLButtonElement>('div.absolute button')!;
		if (fromOption) option.focus();

		await fireEvent.click(option);
		await tick();

		// The label around the field passes the click on to it, as the option is gone by then.
		await fireEvent.click(input);

		expect(input).toHaveFocus();
		expect(input.value).toBe('64');
		expect(container.querySelectorAll('div.absolute button').length).toBe(0);
	});

	it('opens the list again on a press on the field that has the focus', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128] });
		const input = container.querySelector('input')!;
		input.focus();
		await tick();
		await fireEvent.click(container.querySelector('div.absolute button')!);

		await fireEvent.mouseDown(input);
		await tick();

		expect(container.querySelectorAll('div.absolute button').length).toBe(2);
	});

	it('leaves the list closed when the window gets its focus back, with the focus on the field', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128] });
		const input = container.querySelector('input')!;
		const optionCount = () => container.querySelectorAll('div.absolute button').length;
		input.focus();
		await tick();
		await fireEvent.click(container.querySelector('div.absolute button')!);
		expect(optionCount()).toBe(0);

		// The field stays the active element of the page while another window has the focus.
		await fireEvent.blur(input);
		await fireEvent.focus(input);

		expect(input).toHaveFocus();
		expect(optionCount()).toBe(0);
	});

	it('opens the list when the focus comes from another field', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128] });
		const input = container.querySelector('input')!;
		input.focus();
		await tick();
		await fireEvent.keyDown(input, { key: 'Escape' });
		expect(container.querySelectorAll('div.absolute button').length).toBe(0);

		input.blur();
		input.focus();
		await tick();

		expect(container.querySelectorAll('div.absolute button').length).toBe(2);
	});

	describe('with the keyboard', () => {
		const options = [64, 128, 256];
		const setup = async () => {
			const { container } = render(ComboField, { label: 'L', value: 192, options });
			const input = container.querySelector('input')!;
			input.focus();
			await tick();
			const optionButtons = () =>
				Array.from(container.querySelectorAll<HTMLButtonElement>('div.absolute button'));
			const highlighted = () => {
				const id = input.getAttribute('aria-activedescendant');
				return id === null ? null : container.querySelector(`[id="${id}"]`)?.textContent?.trim();
			};
			const press = async (init: KeyboardEventInit) => {
				const notPrevented = await fireEvent.keyDown(input, init);
				await tick();
				return notPrevented;
			};
			return { input, optionButtons, highlighted, press };
		};

		it('keeps the options out of the Tab order', async () => {
			const { optionButtons } = await setup();

			expect(optionButtons().length).toBe(3);
			for (const option of optionButtons()) expect(option).toHaveAttribute('tabindex', '-1');
		});

		it.each([
			['Tab', { key: 'Tab' }],
			['Shift+Tab', { key: 'Tab', shiftKey: true }],
			['Shift+Tab, which WebKitGTK names Unidentified', { key: 'Unidentified', code: 'Tab' }]
		])('closes the list when %s leaves the field', async (_name, init) => {
			const { optionButtons, press } = await setup();

			const notPrevented = await press(init);

			expect(optionButtons().length).toBe(0);
			expect(notPrevented, 'Tab goes on to the next field').toBe(true);
		});

		it('keeps what was typed when Tab leaves the field and no option is highlighted', async () => {
			const { input, optionButtons, press } = await setup();
			await fireEvent.input(input, { target: { value: '100' } });

			await press({ key: 'Tab' });

			expect(input.value).toBe('100');
			expect(optionButtons().length).toBe(0);
		});

		it('chooses the highlighted option when Tab leaves the field', async () => {
			const { input, optionButtons, press } = await setup();
			await press({ key: 'ArrowDown' });
			await press({ key: 'ArrowDown' });

			await press({ key: 'Tab' });

			expect(input.value).toBe('128');
			expect(optionButtons().length).toBe(0);
		});

		it('starts at the first option with ArrowDown, and at the last with ArrowUp', async () => {
			const { highlighted, press } = await setup();
			expect(highlighted()).toBeNull();

			await press({ key: 'ArrowDown' });
			expect(highlighted()).toBe('64');

			await press({ key: 'Escape' });
			await press({ key: 'ArrowUp' });
			expect(highlighted()).toBe('256');
		});

		it('moves the highlight and stops at both ends', async () => {
			const { highlighted, press } = await setup();

			await press({ key: 'ArrowUp' });
			await press({ key: 'ArrowUp' });
			expect(highlighted()).toBe('128');
			await press({ key: 'ArrowDown' });
			await press({ key: 'ArrowDown' });
			expect(highlighted()).toBe('256');
			await press({ key: 'ArrowUp' });
			await press({ key: 'ArrowUp' });
			await press({ key: 'ArrowUp' });
			expect(highlighted()).toBe('64');
		});

		it('marks the highlighted option, and no other, as selected', async () => {
			const { optionButtons, press } = await setup();

			await press({ key: 'ArrowDown' });
			await press({ key: 'ArrowDown' });

			expect(optionButtons().map((option) => option.getAttribute('aria-selected'))).toEqual([
				'false',
				'true',
				'false'
			]);
		});

		it('opens a closed list with ArrowDown', async () => {
			const { optionButtons, highlighted, press } = await setup();
			await press({ key: 'Escape' });
			expect(optionButtons().length).toBe(0);

			await press({ key: 'ArrowDown' });

			expect(optionButtons().length).toBe(3);
			expect(highlighted()).toBe('64');
		});

		it('chooses the highlighted option with Enter, and the focus stays on the field', async () => {
			const { input, optionButtons, press } = await setup();
			await press({ key: 'ArrowDown' });

			const notPrevented = await press({ key: 'Enter' });

			expect(input.value).toBe('64');
			expect(optionButtons().length).toBe(0);
			expect(input).toHaveFocus();
			expect(notPrevented, 'Enter does not go on to a default button').toBe(false);
		});

		it('leaves Enter alone when no option is highlighted', async () => {
			const { input, optionButtons, press } = await setup();

			const notPrevented = await press({ key: 'Enter' });

			expect(notPrevented).toBe(true);
			expect(input.value).toBe('192');
			expect(optionButtons().length).toBe(3);
		});

		it('drops the highlight when the text changes, so Tab keeps the text', async () => {
			const { input, highlighted, press } = await setup();
			await press({ key: 'ArrowDown' });

			await fireEvent.input(input, { target: { value: '100' } });
			expect(highlighted()).toBeNull();
			await press({ key: 'Tab' });

			expect(input.value).toBe('100');
		});

		it('drops the highlight when the list closes', async () => {
			const { highlighted, press } = await setup();
			await press({ key: 'ArrowDown' });
			await press({ key: 'ArrowDown' });

			await press({ key: 'Escape' });
			await press({ key: 'ArrowDown' });

			expect(highlighted()).toBe('64');
		});
	});

	it('closes dropdown on Escape key', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128, 256] });
		await fireEvent.focus(container.querySelector('input')!);
		await tick();
		await fireEvent.keyDown(container.querySelector('input')!, { key: 'Escape' });
		await tick();
		const dropdownButtons = container.querySelectorAll('div.absolute button');
		expect(dropdownButtons.length).toBe(0);
	});

	it('keeps Escape from reaching window listeners while the dropdown is open', async () => {
		const windowKeydown = vi.fn();
		window.addEventListener('keydown', windowKeydown);
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128, 256] });
		const input = container.querySelector('input')!;
		await fireEvent.focus(input);
		await tick();
		await fireEvent.keyDown(input, { key: 'Escape' });
		window.removeEventListener('keydown', windowKeydown);
		expect(windowKeydown).not.toHaveBeenCalled();
	});

	it('lets Escape reach window listeners when the dropdown is closed', async () => {
		const windowKeydown = vi.fn();
		window.addEventListener('keydown', windowKeydown);
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128, 256] });
		await fireEvent.keyDown(container.querySelector('input')!, { key: 'Escape' });
		window.removeEventListener('keydown', windowKeydown);
		expect(windowKeydown).toHaveBeenCalledOnce();
	});

	it('snaps back to formatted value on blur with invalid input', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [128] });
		const input = container.querySelector('input') as HTMLInputElement;
		await fireEvent.input(input, { target: { value: 'xyz' } });
		await fireEvent.blur(input);
		await tick();
		expect(input.value).toBe('128');
	});

	it('toggles dropdown on chevron button click', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128] });
		const toggleButton = container.querySelector(
			'button[aria-label="Toggle options"]'
		) as HTMLButtonElement;
		await fireEvent.click(toggleButton);
		await tick();
		const dropdownButtons = container.querySelectorAll('div.absolute button');
		expect(dropdownButtons.length).toBeGreaterThan(0);
		await fireEvent.click(toggleButton);
		await tick();
		expect(container.querySelectorAll('div.absolute button').length).toBe(0);
	});

	it('closes dropdown on mousedown outside wrapper', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128] });
		await fireEvent.focus(container.querySelector('input')!);
		await tick();
		await fireEvent.mouseDown(document.body);
		await tick();
		expect(container.querySelectorAll('div.absolute button').length).toBe(0);
	});

	it('updates value when user types a valid option value', async () => {
		const { container } = render(ComboField, { label: 'L', value: 64, options: [64, 128, 256] });
		const input = container.querySelector('input') as HTMLInputElement;
		await fireEvent.input(input, { target: { value: '128' } });
		await tick();
		expect(input.value).toBe('128');
	});

	it('does not update value when empty string typed', async () => {
		const { container } = render(ComboField, { label: 'L', value: 64, options: [64, 128] });
		const input = container.querySelector('input') as HTMLInputElement;
		await fireEvent.input(input, { target: { value: '' } });
		await tick();
		await fireEvent.blur(input);
		await tick();
		expect(input.value).toBe('64');
	});

	it('stays open on mousedown inside the wrapper', async () => {
		const { container } = render((await import('./ComboField.svelte')).default, {
			label: 'L',
			value: 128,
			options: [128, 192]
		});
		const input = container.querySelector('input') as HTMLInputElement;
		await fireEvent.focus(input);
		await fireEvent.mouseDown(input);
		expect(container.querySelectorAll('button').length).toBeGreaterThan(1);
	});

	it('ignores non-Escape keys', async () => {
		const { container } = render((await import('./ComboField.svelte')).default, {
			label: 'L',
			value: 128,
			options: [128, 192]
		});
		const input = container.querySelector('input') as HTMLInputElement;
		await fireEvent.focus(input);
		await fireEvent.keyDown(input, { key: 'a' });
		expect(container.querySelectorAll('button').length).toBeGreaterThan(1);
	});

	it('prevents focus steal on chevron and option mousedown', async () => {
		const { container } = render((await import('./ComboField.svelte')).default, {
			label: 'L',
			value: 128,
			options: [128, 192],
			suffix: 'kbps'
		});
		const chevron = container.querySelector('[aria-label="Toggle options"]') as HTMLButtonElement;
		await fireEvent.mouseDown(chevron);
		const input = container.querySelector('input') as HTMLInputElement;
		await fireEvent.focus(input);
		const optionButtons = [...container.querySelectorAll('button')].filter((b) =>
			b.textContent?.includes('192')
		);
		expect(optionButtons.length).toBe(1);
		await fireEvent.mouseDown(optionButtons[0]);
		expect(optionButtons[0].textContent).toContain('kbps');
	});

	it('mousedown outside does nothing when dropdown already closed', async () => {
		const { container } = render(ComboField, { label: 'L', value: 128, options: [64, 128] });
		await fireEvent.mouseDown(document.body);
		await tick();
		expect(container.querySelectorAll('div.absolute button').length).toBe(0);
	});
});
