import { render } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import type { HostApi } from './host-api';
import LevelMeter from './LevelMeter.svelte';

it('leaves the drawing to Streamline, for as long as it is there', async () => {
	const hide = vi.fn();
	const showMeter = vi.fn(() => hide);
	const { getByRole, rerender, unmount } = render(LevelMeter, {
		hostApi: { showMeter } as unknown as HostApi,
		instance: 'deck-1',
		interface: 'streamline:deck@1',
		label: 'Level of deck 1'
	});
	const element = getByRole('img', { name: 'Level of deck 1' });
	expect(showMeter).toHaveBeenCalledExactlyOnceWith(element, {
		instance: 'deck-1',
		interface: 'streamline:deck@1'
	});

	await rerender({ instance: 'deck-2' });
	expect(hide).toHaveBeenCalledOnce();
	expect(showMeter).toHaveBeenLastCalledWith(element, {
		instance: 'deck-2',
		interface: 'streamline:deck@1'
	});

	unmount();
	expect(hide).toHaveBeenCalledTimes(2);
});
