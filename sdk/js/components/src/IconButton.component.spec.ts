import { describe, it, expect, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({
	FontAwesomeIcon: vi.fn()
}));

import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
import IconButton from './IconButton.svelte';

const fakeIcon = {} as import('@fortawesome/fontawesome-svg-core').IconDefinition;

describe('IconButton', () => {
	it('renders with aria-label from title', () => {
		const { getByRole } = render(IconButton, { icon: fakeIcon, title: 'Play' });
		expect(getByRole('button', { name: 'Play' })).toBeTruthy();
	});

	it('draws the new icon when the icon changes', async () => {
		const stopIcon = { iconName: 'stop' } as typeof fakeIcon;
		const { rerender } = render(IconButton, { icon: fakeIcon, title: 'Play' });
		vi.mocked(FontAwesomeIcon).mockClear();

		await rerender({ icon: stopIcon, title: 'Stop' });

		expect(FontAwesomeIcon).toHaveBeenCalledOnce();
		expect(FontAwesomeIcon).toHaveBeenCalledWith(
			expect.anything(),
			expect.objectContaining({ icon: stopIcon })
		);
	});

	it('calls onclick when clicked', async () => {
		const onclick = vi.fn();
		const { getByRole } = render(IconButton, { icon: fakeIcon, title: 'Play', onclick });
		await fireEvent.click(getByRole('button'));
		expect(onclick).toHaveBeenCalledOnce();
	});

	it('calls onpointerdown when the pointer goes down on it, before the click', async () => {
		const onpointerdown = vi.fn();
		const { getByRole } = render(IconButton, { icon: fakeIcon, title: 'Menu', onpointerdown });

		await fireEvent.pointerDown(getByRole('button'));

		expect(onpointerdown).toHaveBeenCalledOnce();
	});

	it('is disabled when disabled prop set', () => {
		const { getByRole } = render(IconButton, { icon: fakeIcon, title: 'Play', disabled: true });
		expect((getByRole('button') as HTMLButtonElement).disabled).toBe(true);
	});

	it('applies active class when active', () => {
		const { getByRole } = render(IconButton, { icon: fakeIcon, title: 'Play', active: true });
		expect(getByRole('button').className).toContain('bg-primary-800');
	});

	it('applies destructive hover classes when destructive', () => {
		const { getByRole } = render(IconButton, {
			icon: fakeIcon,
			title: 'Delete',
			destructive: true
		});
		expect(getByRole('button').className).toContain('hover:bg-danger-950');
	});

	it.each([
		['plain', {}],
		['destructive', { destructive: true }],
		['active', { active: true }],
		['success', { active: true, activeVariant: 'success' as const }],
		['danger', { active: true, activeVariant: 'danger' as const }]
	])('keeps its colours under the pointer while it is off: %s', (_, variant) => {
		const { getByRole } = render(IconButton, { icon: fakeIcon, title: 'Eject', ...variant });

		const classes = [...getByRole('button').classList];

		expect(classes.filter((name) => name.startsWith('hover:'))).toEqual([]);
	});

	it('applies success active classes when active and activeVariant is success', () => {
		const { getByRole } = render(IconButton, {
			icon: fakeIcon,
			title: 'On Air',
			active: true,
			activeVariant: 'success'
		});
		expect(getByRole('button').className).toContain('bg-success-900');
	});

	it('applies danger active classes when active and activeVariant is danger', () => {
		const { getByRole } = render(IconButton, {
			icon: fakeIcon,
			title: 'Rec',
			active: true,
			activeVariant: 'danger'
		});
		expect(getByRole('button').className).toContain('bg-danger-700');
	});
});
