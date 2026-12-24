import { flushSync } from 'svelte';
import { describe, expect, it } from 'vitest';
import { WindowToasts } from './window-toasts.svelte';

describe('WindowToasts in an effect', () => {
	it('lets a module show and close toasts in an effect, without the effect running again for them', () => {
		const windowToasts = new WindowToasts();
		const showToast = windowToasts.showIn('library');
		let runs = 0;

		const stop = $effect.root(() => {
			$effect(() => {
				runs++;
				showToast({ kind: 'error', text: 'a problem', lasting: true });
				const close = showToast({ kind: 'info', text: 'a note' });
				close();
			});
		});
		flushSync();
		showToast({ kind: 'warning', text: 'from elsewhere' });
		flushSync();

		expect(runs).toBe(1);
		expect(windowToasts.in('library').map((toast) => toast.text)).toEqual([
			'a problem',
			'from elsewhere'
		]);
		stop();
	});
});
