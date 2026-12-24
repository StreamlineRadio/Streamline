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
			{
				id: expect.any(Number),
				kind: 'error',
				text: "Couldn't load a.mp3",
				lasting: false,
				folded: false
			}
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

	it('takes only the kind, the text and whether it lasts from what a module shows', () => {
		const windowToasts = new WindowToasts();
		const fromModule = { kind: 'info', text: 'Done', lasting: true, durationMs: 1 } as const;

		windowToasts.showIn('deck-a')(fromModule);

		expect(Object.keys(windowToasts.in('deck-a')[0]).sort()).toEqual([
			'folded',
			'id',
			'kind',
			'lasting',
			'text'
		]);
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

	describe('a toast that lasts', () => {
		const lastingIn = (windowToasts: WindowToasts, windowId: string, text: string) =>
			windowToasts.showIn(windowId)({ kind: 'error', text, lasting: true });

		it('is open, not folded, when it comes', () => {
			const windowToasts = new WindowToasts();

			lastingIn(windowToasts, 'library', 'The disk is gone');

			expect(windowToasts.in('library')[0]).toMatchObject({ lasting: true, folded: false });
			expect(windowToasts.foldedIn('library')).toBe(0);
		});

		it('folds, which keeps it in the window and counts it for the icon', () => {
			const windowToasts = new WindowToasts();
			lastingIn(windowToasts, 'library', 'The disk is gone');

			windowToasts.fold('library', windowToasts.in('library')[0].id);

			expect(windowToasts.in('library')[0].folded).toBe(true);
			expect(windowToasts.foldedIn('library')).toBe(1);
		});

		it('leaves a toast with a countdown open when it is told to fold, since only a problem that lasts has an icon', () => {
			const windowToasts = new WindowToasts();
			windowToasts.showIn('library')({ kind: 'error', text: 'Counts down' });

			windowToasts.fold('library', windowToasts.in('library')[0].id);

			expect(windowToasts.in('library')[0].folded).toBe(false);
			expect(windowToasts.foldedIn('library')).toBe(0);
		});

		it('opens every folded toast of the window again with one call, and no other window', () => {
			const windowToasts = new WindowToasts();
			lastingIn(windowToasts, 'library', 'first');
			lastingIn(windowToasts, 'library', 'second');
			lastingIn(windowToasts, 'other', 'elsewhere');
			for (const { id } of windowToasts.in('library')) windowToasts.fold('library', id);
			windowToasts.fold('other', windowToasts.in('other')[0].id);

			windowToasts.unfoldAll('library');

			expect(windowToasts.in('library').map((toast) => toast.folded)).toEqual([false, false]);
			expect(windowToasts.foldedIn('library')).toBe(0);
			expect(windowToasts.foldedIn('other')).toBe(1);
		});

		it('goes without being shown again when the module closes it while it is folded', () => {
			const windowToasts = new WindowToasts();
			const close = lastingIn(windowToasts, 'library', 'The disk is gone');
			windowToasts.fold('library', windowToasts.in('library')[0].id);

			close();

			expect(windowToasts.in('library')).toEqual([]);
			expect(windowToasts.foldedIn('library')).toBe(0);
		});

		it('is a new, open toast when the problem comes back after it was folded and solved', () => {
			const windowToasts = new WindowToasts();
			const close = lastingIn(windowToasts, 'library', 'The disk is gone');
			windowToasts.fold('library', windowToasts.in('library')[0].id);
			close();

			lastingIn(windowToasts, 'library', 'The disk is gone');

			expect(windowToasts.in('library')).toHaveLength(1);
			expect(windowToasts.in('library')[0].folded).toBe(false);
		});

		it('keeps the other toasts as they are when one folds', () => {
			const windowToasts = new WindowToasts();
			lastingIn(windowToasts, 'library', 'first');
			lastingIn(windowToasts, 'library', 'second');

			windowToasts.fold('library', windowToasts.in('library')[0].id);

			expect(windowToasts.in('library').map((toast) => toast.folded)).toEqual([true, false]);
		});
	});
});
