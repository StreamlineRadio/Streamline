import { describe, expect, it } from 'vitest';
import { WindowToasts } from './window-toasts.svelte';

const texts = (windowToasts: WindowToasts, windowId: string) =>
	windowToasts.in(windowId).map((toast) => toast.text);

describe('WindowToasts', () => {
	it('has no toasts in a window nothing was shown in', () => {
		expect(new WindowToasts().in('deck-a')).toEqual([]);
	});

	it('keeps a toast in the window it was shown in, and in no other', () => {
		const windowToasts = new WindowToasts();

		windowToasts.showIn('deck-a')({ kind: 'error', text: "Couldn't load a.mp3" });

		expect(windowToasts.in('deck-a')).toEqual([
			{ id: expect.any(Number), kind: 'error', text: "Couldn't load a.mp3" }
		]);
		expect(windowToasts.in('deck-b')).toEqual([]);
	});

	it('keeps the toasts of a window oldest first, each with its own id', () => {
		const windowToasts = new WindowToasts();
		const showToast = windowToasts.showIn('library');

		showToast({ kind: 'info', text: 'first' });
		showToast({ kind: 'warning', text: 'second' });

		expect(texts(windowToasts, 'library')).toEqual(['first', 'second']);
		const [first, second] = windowToasts.in('library');
		expect(first.id).not.toEqual(second.id);
	});

	it('takes only the kind and the text of what a module shows', () => {
		const windowToasts = new WindowToasts();
		const fromModule = { kind: 'info', text: 'Done', durationMs: 1 } as const;

		windowToasts.showIn('deck-a')(fromModule);

		expect(Object.keys(windowToasts.in('deck-a')[0]).sort()).toEqual(['id', 'kind', 'text']);
	});

	it('closes the toast with the function the call returns, and nothing else when called again', () => {
		const windowToasts = new WindowToasts();
		const showToast = windowToasts.showIn('deck-a');
		const closeFirst = showToast({ kind: 'error', text: 'first' });
		showToast({ kind: 'error', text: 'second' });

		closeFirst();
		closeFirst();

		expect(texts(windowToasts, 'deck-a')).toEqual(['second']);
	});

	it('closes a toast by its id, as its X does', () => {
		const windowToasts = new WindowToasts();
		windowToasts.showIn('deck-a')({ kind: 'error', text: 'first' });
		windowToasts.showIn('deck-a')({ kind: 'error', text: 'second' });

		windowToasts.close('deck-a', windowToasts.in('deck-a')[0].id);

		expect(texts(windowToasts, 'deck-a')).toEqual(['second']);
	});

	it('forgets the toasts of a window that goes, and keeps those of the others', () => {
		const windowToasts = new WindowToasts();
		const closeGone = windowToasts.showIn('deck-a')({ kind: 'error', text: 'gone' });
		windowToasts.showIn('deck-b')({ kind: 'error', text: 'stays' });

		windowToasts.forget('deck-a');
		closeGone();

		expect(windowToasts.in('deck-a')).toEqual([]);
		expect(texts(windowToasts, 'deck-b')).toEqual(['stays']);
	});
});
