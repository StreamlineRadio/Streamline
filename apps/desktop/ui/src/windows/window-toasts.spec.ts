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
				folded: false,
				repeats: 0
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
			'repeats',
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

	describe('the same message said again', () => {
		it('adds no toast of the same kind and text while one is open, and keeps the open one where it is', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('library');
			showToast({ kind: 'warning', text: 'Try again in a moment.' });
			showToast({ kind: 'info', text: 'other' });
			const openBefore = windowToasts.in('library');

			showToast({ kind: 'warning', text: 'Try again in a moment.' });

			expect(texts(windowToasts, 'library')).toEqual(['Try again in a moment.', 'other']);
			expect(windowToasts.in('library').map((toast) => toast.id)).toEqual(
				openBefore.map((toast) => toast.id)
			);
		});

		it('counts it, so the countdown of the open toast starts over', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('library');

			showToast({ kind: 'warning', text: 'Try again in a moment.' });
			expect(windowToasts.in('library')[0].repeats).toBe(0);
			showToast({ kind: 'warning', text: 'Try again in a moment.' });
			showToast({ kind: 'warning', text: 'Try again in a moment.' });

			expect(windowToasts.in('library')[0].repeats).toBe(2);
		});

		it('keeps a key that is held down and refused at every repeat to one toast', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('library');

			for (let repeat = 0; repeat < 30; repeat++) {
				showToast({ kind: 'warning', text: 'Try again in a moment.' });
			}

			expect(windowToasts.in('library')).toHaveLength(1);
			expect(windowToasts.in('library')[0].repeats).toBe(29);
		});

		it('stacks a message with another text or another kind', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('library');

			showToast({ kind: 'warning', text: 'Try again in a moment.' });
			showToast({ kind: 'error', text: 'Try again in a moment.' });
			showToast({ kind: 'warning', text: 'The list changed. Try again.' });

			expect(windowToasts.in('library').map((toast) => [toast.kind, toast.text])).toEqual([
				['warning', 'Try again in a moment.'],
				['error', 'Try again in a moment.'],
				['warning', 'The list changed. Try again.']
			]);
		});

		it('adds it again once the open one is closed', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('library');
			const close = showToast({ kind: 'warning', text: 'Try again in a moment.' });
			close();

			showToast({ kind: 'warning', text: 'Try again in a moment.' });

			expect(windowToasts.in('library')).toHaveLength(1);
			expect(windowToasts.in('library')[0].repeats).toBe(0);
		});

		it('closes the open toast only once every call that showed it has closed it', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('deck-a');
			const closeFirst = showToast({ kind: 'error', text: "Couldn't load a.mp3" });
			const closeSecond = showToast({ kind: 'error', text: "Couldn't load a.mp3" });

			closeFirst();
			expect(texts(windowToasts, 'deck-a')).toEqual(["Couldn't load a.mp3"]);
			closeSecond();

			expect(windowToasts.in('deck-a')).toEqual([]);
		});

		it('counts a call that closes twice once', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('deck-a');
			const closeFirst = showToast({ kind: 'error', text: "Couldn't load a.mp3" });
			showToast({ kind: 'error', text: "Couldn't load a.mp3" });

			closeFirst();
			closeFirst();

			expect(texts(windowToasts, 'deck-a')).toEqual(["Couldn't load a.mp3"]);
		});

		it('closes it for every call with the X, and leaves a newer toast with the same text alone', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('deck-a');
			const closeFirst = showToast({ kind: 'error', text: "Couldn't load a.mp3" });
			showToast({ kind: 'error', text: "Couldn't load a.mp3" });

			windowToasts.close('deck-a', windowToasts.in('deck-a')[0].id);
			expect(windowToasts.in('deck-a')).toEqual([]);
			const closeNewer = showToast({ kind: 'error', text: "Couldn't load a.mp3" });
			closeFirst();

			expect(texts(windowToasts, 'deck-a')).toEqual(["Couldn't load a.mp3"]);
			closeNewer();
			expect(windowToasts.in('deck-a')).toEqual([]);
		});

		it('does not close the message of a later load when an earlier load with the same text ends', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('deck-a');
			const endOfLoadOne = showToast({ kind: 'error', text: "Couldn't load a.mp3" });
			const endOfLoadTwo = showToast({ kind: 'error', text: "Couldn't load a.mp3" });

			endOfLoadOne();

			expect(texts(windowToasts, 'deck-a')).toEqual(["Couldn't load a.mp3"]);
			endOfLoadTwo();
			expect(windowToasts.in('deck-a')).toEqual([]);
		});

		it('keeps the toasts of two windows apart', () => {
			const windowToasts = new WindowToasts();

			windowToasts.showIn('deck-a')({ kind: 'error', text: "Couldn't load." });
			windowToasts.showIn('deck-b')({ kind: 'error', text: "Couldn't load." });

			expect(texts(windowToasts, 'deck-a')).toEqual(["Couldn't load."]);
			expect(texts(windowToasts, 'deck-b')).toEqual(["Couldn't load."]);
		});

		it('adds no toast of a problem that is folded, as it is still open', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('library');
			showToast({ kind: 'error', text: 'The disk is gone', lasting: true });
			windowToasts.fold('library', windowToasts.in('library')[0].id);

			showToast({ kind: 'error', text: 'The disk is gone', lasting: true });

			expect(windowToasts.in('library')).toHaveLength(1);
			expect(windowToasts.foldedIn('library')).toBe(1);
		});
	});

	describe('the same message said again while it waits undrawn', () => {
		const sayThree = (windowToasts: WindowToasts, fits: number) => {
			windowToasts.setFit('library', fits);
			const showToast = windowToasts.showIn('library');
			showToast({ kind: 'warning', text: 'first' });
			showToast({ kind: 'warning', text: 'second' });
			showToast({ kind: 'warning', text: 'third' });
			return showToast;
		};

		it('moves it to the front, so it shows', () => {
			const windowToasts = new WindowToasts();
			const showToast = sayThree(windowToasts, 2);

			showToast({ kind: 'warning', text: 'first' });

			expect(texts(windowToasts, 'library')).toEqual(['second', 'third', 'first']);
			expect(windowToasts.in('library')[2].repeats).toBe(1);
		});

		it('leaves one that is drawn where it is', () => {
			const windowToasts = new WindowToasts();
			const showToast = sayThree(windowToasts, 2);

			showToast({ kind: 'warning', text: 'second' });

			expect(texts(windowToasts, 'library')).toEqual(['first', 'second', 'third']);
		});

		it('leaves all of them where they are while none waits', () => {
			const windowToasts = new WindowToasts();
			const showToast = sayThree(windowToasts, 3);

			showToast({ kind: 'warning', text: 'first' });

			expect(texts(windowToasts, 'library')).toEqual(['first', 'second', 'third']);
		});

		it('leaves them where they are when it is not known how many fit', () => {
			const windowToasts = new WindowToasts();
			const showToast = windowToasts.showIn('library');
			showToast({ kind: 'warning', text: 'first' });
			showToast({ kind: 'warning', text: 'second' });

			showToast({ kind: 'warning', text: 'first' });

			expect(texts(windowToasts, 'library')).toEqual(['first', 'second']);
		});

		it('counts only the toasts that are not folded as drawn, and leaves a folded one folded', () => {
			const windowToasts = new WindowToasts();
			windowToasts.setFit('library', 1);
			const showToast = windowToasts.showIn('library');
			showToast({ kind: 'error', text: 'problem', lasting: true });
			windowToasts.fold('library', windowToasts.in('library')[0].id);
			showToast({ kind: 'warning', text: 'first' });
			showToast({ kind: 'warning', text: 'second' });

			showToast({ kind: 'error', text: 'problem', lasting: true });
			expect(texts(windowToasts, 'library')).toEqual(['problem', 'first', 'second']);
			expect(windowToasts.foldedIn('library')).toBe(1);
			showToast({ kind: 'warning', text: 'first' });

			expect(texts(windowToasts, 'library')).toEqual(['problem', 'second', 'first']);
		});

		it('is a matter of each window', () => {
			const windowToasts = new WindowToasts();
			windowToasts.setFit('library', 1);
			windowToasts.showIn('deck-a')({ kind: 'warning', text: 'first' });
			windowToasts.showIn('deck-a')({ kind: 'warning', text: 'second' });

			windowToasts.showIn('deck-a')({ kind: 'warning', text: 'first' });

			expect(texts(windowToasts, 'deck-a')).toEqual(['first', 'second']);
		});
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

		it('puts what it opens in front of the newer toasts, in the order they had, and leaves the open ones where they are', () => {
			const windowToasts = new WindowToasts();
			lastingIn(windowToasts, 'library', 'first problem');
			lastingIn(windowToasts, 'library', 'second problem');
			for (const { id } of windowToasts.in('library')) windowToasts.fold('library', id);
			windowToasts.showIn('library')({ kind: 'info', text: 'newer' });
			lastingIn(windowToasts, 'library', 'open problem');

			windowToasts.unfoldAll('library');

			expect(texts(windowToasts, 'library')).toEqual([
				'newer',
				'open problem',
				'first problem',
				'second problem'
			]);
		});

		it('changes nothing when no toast is folded', () => {
			const windowToasts = new WindowToasts();
			windowToasts.showIn('library')({ kind: 'info', text: 'first' });
			windowToasts.showIn('library')({ kind: 'info', text: 'second' });
			const before = windowToasts.in('library');

			windowToasts.unfoldAll('library');

			expect(windowToasts.in('library')).toBe(before);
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

	it('counts what a minimized window does not show: the warnings, the errors and the folded toasts', () => {
		const windowToasts = new WindowToasts();
		const showToast = windowToasts.showIn('library');
		showToast({ kind: 'info', text: 'info' });
		showToast({ kind: 'success', text: 'success' });
		showToast({ kind: 'warning', text: 'warning' });
		showToast({ kind: 'error', text: 'error', lasting: true });

		windowToasts.fold('library', windowToasts.in('library')[3].id);

		expect(windowToasts.problemsIn('library')).toBe(2);
		expect(windowToasts.problemsIn('other')).toBe(0);
	});
});
