import { describe, it, expect } from 'vitest';
import { render } from '@testing-library/svelte';
import OnAirIndicator from './OnAirIndicator.svelte';

describe('OnAirIndicator', () => {
	it('shows OFF AIR when inactive', () => {
		const { getByText } = render(OnAirIndicator, { active: false });
		expect(getByText('OFF AIR')).toBeTruthy();
	});

	it('shows ON AIR when active', () => {
		const { getByText } = render(OnAirIndicator, { active: true });
		expect(getByText('ON AIR')).toBeTruthy();
	});

	it('applies pulse animation class when active', () => {
		const { container } = render(OnAirIndicator, { active: true });
		expect(container.querySelector('.animate-pulse')).toBeTruthy();
	});

	it('does not apply pulse animation class when inactive', () => {
		const { container } = render(OnAirIndicator, { active: false });
		expect(container.querySelector('.animate-pulse')).toBeNull();
	});

	it('stops the pulse for people who prefer reduced motion', () => {
		const { container } = render(OnAirIndicator, { active: true });
		expect(container.querySelector('.animate-pulse')).toHaveClass('motion-reduce:animate-none');
	});

	it('announces the change politely, without interrupting', async () => {
		const { getByRole, queryByRole, rerender } = render(OnAirIndicator, { active: false });
		const indicator = getByRole('status');
		expect(indicator).toHaveTextContent('OFF AIR');

		await rerender({ active: true });

		expect(getByRole('status')).toBe(indicator);
		expect(indicator).toHaveTextContent('ON AIR');
		expect(queryByRole('alert')).toBeNull();
	});

	it('keeps the lamp out of the announcement, since the text says it', () => {
		const { container } = render(OnAirIndicator, { active: true });
		expect(container.querySelector('.rounded-full')).toHaveAttribute('aria-hidden', 'true');
	});

	it('reserves the room of the longer label, so the words next to it stay put (class check only, jsdom has no layout)', async () => {
		const { container, rerender } = render(OnAirIndicator, { active: false });
		const label = () => container.querySelector<HTMLElement>('[data-slot="on-air-label"]')!;
		expect(label().dataset.widest).toBe('OFF AIR');
		const element = label();

		await rerender({ active: true });

		expect(label()).toBe(element);
		expect(label().dataset.widest).toBe('OFF AIR');
	});
});
