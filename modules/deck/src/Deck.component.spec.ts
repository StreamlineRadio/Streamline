import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import Deck from './Deck.svelte';
import type { DeckState } from './deck-state';
import { MAX_GAIN } from './fader';

const loaded: DeckState = {
	song: { title: 'Song Title', artist: 'The Artist' },
	duration: 180,
	position: 65.4,
	isReady: true,
	isPlaying: false,
	isBuffering: false,
	volume: 1,
	startedAt: 1000,
	loadId: 1,
	loadingFile: null,
	startFailed: false
};

const empty: DeckState = {
	...loaded,
	song: null,
	duration: 0,
	position: 0,
	isReady: false,
	loadId: null
};

function renderDeck(deck: DeckState | undefined, extra: Record<string, unknown> = {}) {
	const actions = {
		onplay: vi.fn(),
		onpause: vi.fn(),
		onstop: vi.fn(),
		oneject: vi.fn(),
		onseek: vi.fn(),
		onvolume: vi.fn(),
		onfadeout: vi.fn()
	};
	const rendered = render(Deck, { deck, fadeOutMs: 3000, ...actions, ...extra });
	return { ...rendered, ...actions };
}

const remaining = () => screen.getByTestId('deck-remaining');

describe('Deck', () => {
	afterEach(() => {
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	it('asks for a song while it is empty, and has nothing to play, stop, eject, fade or seek', () => {
		renderDeck(empty);

		expect(screen.getByText('Drop a song here')).toBeInTheDocument();
		expect(screen.getByRole('button', { name: 'Play' })).toBeDisabled();
		expect(screen.getByRole('button', { name: 'Stop' })).toBeDisabled();
		expect(screen.getByRole('button', { name: 'Eject' })).toBeDisabled();
		expect(screen.getByRole('button', { name: 'Fade out' })).toBeDisabled();
		expect(screen.getByRole('slider', { name: 'Position in the song' })).toBeDisabled();
	});

	it('shows the song, its position, its length and the time left', () => {
		renderDeck(loaded);

		expect(screen.getByText('Song Title')).toBeInTheDocument();
		expect(screen.getByText('The Artist')).toBeInTheDocument();
		expect(screen.getByTestId('deck-position')).toHaveTextContent('1:05.4');
		expect(screen.getByTestId('deck-duration')).toHaveTextContent('3:00.0');
		expect(remaining()).toHaveTextContent('-1:54.6');
	});

	describe('a song without a known length', () => {
		const withoutLength: DeckState = { ...loaded, duration: 0, isPlaying: true };
		const times = () =>
			['deck-position', 'deck-duration', 'deck-remaining'].map((testId) =>
				screen.getByTestId(testId).textContent.trim()
			);

		it('says so where its length and the time left come, and goes on with the elapsed time', async () => {
			const { rerender } = renderDeck(withoutLength);
			expect(times()).toEqual(['1:05.4', '--:--', '--:--']);

			await rerender({ deck: { ...withoutLength, position: 66 } });
			expect(times()).toEqual(['1:06.0', '--:--', '--:--']);

			await rerender({ deck: { ...withoutLength, position: 66, duration: 180 } });
			expect(times()).toEqual(['1:06.0', '3:00.0', '-1:54.0']);
		});

		it.each([126, 154, 400])(
			'moves nothing when its length comes in, in a deck of %i px: only the texts change',
			async (width) => {
				vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(width);
				const { container, rerender } = renderDeck({ ...withoutLength, position: 0 });
				const elements = () => [...container.querySelectorAll('*')];
				const classes = () => elements().map((element) => element.getAttribute('class'));
				const elementsBefore = elements();
				const classesBefore = classes();

				await rerender({ deck: { ...withoutLength, position: 0, duration: 5_999.9 } });

				expect(times()).toEqual(['0:00.0', '99:59.9', '-99:59.9']);
				expect(elements()).toEqual(elementsBefore);
				expect(classes()).toEqual(classesBefore);
				// As wide as the longest time below 100 minutes.
				expect(screen.getByTestId('deck-duration')).toHaveClass('min-w-[7ch]');
				expect(remaining()).toHaveClass('min-w-[8ch]');
			}
		);

		it('shows the time left of its fade-out', async () => {
			renderDeck(withoutLength);

			await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));

			expect(times()).toEqual(['1:05.4', '--:--', '-0:03.0']);
		});
	});

	it('has times of zero while it is empty', () => {
		renderDeck(empty);

		expect(screen.getByTestId('deck-duration')).toHaveTextContent('0:00.0');
		expect(remaining()).toHaveTextContent('-0:00.0');
	});

	it('lets the title and artist of the song be selected', () => {
		renderDeck(loaded);

		expect(screen.getByText('Song Title')).toHaveClass('select-text');
		expect(screen.getByText('The Artist')).toHaveClass('select-text');
	});

	it('plays a paused song', async () => {
		const { onplay } = renderDeck(loaded);

		await fireEvent.click(screen.getByRole('button', { name: 'Play' }));

		expect(onplay).toHaveBeenCalledOnce();
	});

	it('pauses a playing song', async () => {
		const { onpause, onplay } = renderDeck({ ...loaded, isPlaying: true });

		await fireEvent.click(screen.getByRole('button', { name: 'Pause' }));

		expect(onpause).toHaveBeenCalledOnce();
		expect(onplay).not.toHaveBeenCalled();
	});

	it.each([
		['a playing', true],
		['a paused', false]
	])('stops and ejects %s song', async (_name, isPlaying) => {
		const { onstop, oneject } = renderDeck({ ...loaded, isPlaying });

		await fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
		expect(onstop).toHaveBeenCalledOnce();
		expect(oneject).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: 'Eject' }));
		expect(oneject).toHaveBeenCalledOnce();
		expect(onstop).toHaveBeenCalledOnce();
	});

	it('goes to the start with Stop, also when a seek was on its way', async () => {
		const { rerender } = renderDeck({ ...loaded, isPlaying: true });
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '30' } });
		await fireEvent.change(slider, { target: { value: '30' } });

		await fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
		await rerender({ deck: { ...loaded, position: 0 } });

		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:00.0');
		expect(remaining()).toHaveTextContent('-3:00.0');
	});

	it('shows the time left in the song again when Stop ends a fade-out', async () => {
		const { rerender } = renderDeck({ ...loaded, isPlaying: true });
		await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));
		expect(remaining()).toHaveTextContent('-0:03.0');

		await fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
		await rerender({ deck: { ...loaded, position: 0 } });

		expect(remaining()).toHaveTextContent('-3:00.0');
	});

	it('fades out a playing song and a paused one', async () => {
		for (const deck of [{ ...loaded, isPlaying: true }, loaded]) {
			const { onfadeout, unmount } = renderDeck(deck);
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeEnabled();

			await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));

			expect(onfadeout).toHaveBeenCalledOnce();
			unmount();
		}
	});

	it('cancels the first load with Eject, and has nothing to stop', async () => {
		const { oneject } = renderDeck({ ...empty, loadingFile: 'slow.mp3' });
		const eject = screen.getByRole('button', { name: 'Eject' });
		expect(eject).toBeEnabled();
		expect(screen.getByRole('button', { name: 'Stop' })).toBeDisabled();

		await fireEvent.click(eject);

		expect(oneject).toHaveBeenCalledOnce();
	});

	describe('a control that turns off while it has the focus', () => {
		const playing = { ...loaded, isPlaying: true };

		it('leaves the focus in the deck: Eject of a load it cancels', async () => {
			const { container, rerender } = renderDeck({ ...empty, loadingFile: 'slow.mp3' });
			screen.getByRole('button', { name: 'Eject' }).focus();

			await rerender({ deck: empty });

			expect(container.firstElementChild).toHaveFocus();
		});

		it.each(['Play', 'Stop', 'Eject'])(
			'leaves the focus in the deck: %s of a deck that is emptied',
			async (name) => {
				const { container, rerender } = renderDeck(loaded);
				screen.getByRole('button', { name }).focus();

				await rerender({ deck: empty });

				expect(container.firstElementChild).toHaveFocus();
			}
		);

		it('leaves the focus in the deck: Fade out once it is pressed', async () => {
			const { container } = renderDeck(playing);
			const button = screen.getByRole('button', { name: 'Fade out' });
			button.focus();

			await fireEvent.click(button);

			expect(button).toBeDisabled();
			expect(container.firstElementChild).toHaveFocus();
		});

		it('leaves the focus in the deck: the slider of a song without a known length', async () => {
			const { container, rerender } = renderDeck(loaded);
			screen.getByRole('slider', { name: 'Position in the song' }).focus();

			await rerender({ deck: { ...loaded, duration: 0, loadId: 2 } });

			expect(container.firstElementChild).toHaveFocus();
		});

		it('takes no focus from elsewhere', async () => {
			const { rerender } = renderDeck(playing);
			const volume = screen.getByRole('slider', { name: 'Volume' });
			volume.focus();
			await rerender({ deck: empty });
			expect(volume).toHaveFocus();

			volume.blur();
			await rerender({ deck: playing });
			await rerender({ deck: empty });
			expect(document.body).toHaveFocus();
		});
	});

	it('shows where a drag of the position would go, and seeks once it is let go', async () => {
		const { onseek } = renderDeck(loaded);
		const slider = screen.getByRole('slider', { name: 'Position in the song' });

		await fireEvent.input(slider, { target: { value: '30' } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:30.0');
		expect(onseek).not.toHaveBeenCalled();

		await fireEvent.change(slider, { target: { value: '31' } });
		expect(onseek).toHaveBeenCalledExactlyOnceWith(31);
	});

	it('follows the deck again once a seek is let go', async () => {
		const { rerender } = renderDeck(loaded);
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '30' } });
		await fireEvent.change(slider, { target: { value: '30' } });

		await rerender({ deck: { ...loaded, position: 30.2 } });

		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:30.2');
	});

	it('keeps showing where a seek was asked until the deck has gone there', async () => {
		const { rerender } = renderDeck(loaded);
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '30' } });
		await fireEvent.change(slider, { target: { value: '30' } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:30.0');

		await rerender({ deck: { ...loaded, isPlaying: true, position: 66 } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:30.0');

		await rerender({ deck: { ...loaded, isPlaying: true, position: 30.2 } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:30.2');

		await rerender({ deck: { ...loaded, isPlaying: true, position: 66 } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('1:06.0');
	});

	describe('asked back to where the deck still is while an earlier seek is on its way', () => {
		const shownPosition = () => screen.getByTestId('deck-position');

		/** Asks the deck, which is at 60 seconds, for `away` and then for 60 again. */
		async function seekAwayAndBack(away: number, state: Partial<DeckState> = {}) {
			const { onseek, rerender } = renderDeck({ ...loaded, ...state, position: 60 });
			const slider = screen.getByRole('slider', { name: 'Position in the song' });
			for (const value of [away, 60]) {
				await fireEvent.input(slider, { target: { value: String(value) } });
				await fireEvent.change(slider, { target: { value: String(value) } });
			}
			expect(onseek.mock.calls).toEqual([[away], [60]]);
			return (position: number, isReady = true) =>
				rerender({ deck: { ...loaded, ...state, position, isReady } });
		}

		it.each([61, 65])(
			'keeps showing the last seek while the deck goes to %d seconds first',
			async (away) => {
				const deckGoesTo = await seekAwayAndBack(away);

				await deckGoesTo(away);
				expect(shownPosition()).toHaveTextContent('1:00.0');
				await deckGoesTo(60);
				expect(shownPosition()).toHaveTextContent('1:00.0');

				await deckGoesTo(62);
				expect(shownPosition()).toHaveTextContent('1:02.0');
			}
		);

		it('keeps showing the last seek on a deck that plays on until a slow earlier seek lands', async () => {
			const deckGoesTo = await seekAwayAndBack(65, { isPlaying: true });

			for (const position of [60.1, 60.3, 60.6, 65, 65.1]) {
				await deckGoesTo(position, false);
				expect(shownPosition()).toHaveTextContent('1:00.0');
			}

			await deckGoesTo(60.1);
			expect(shownPosition()).toHaveTextContent('1:00.1');
		});

		it('follows a playing deck again that went there and back unseen', async () => {
			const deckGoesTo = await seekAwayAndBack(65, { isPlaying: true });

			await deckGoesTo(60.1);
			await deckGoesTo(60.3);

			expect(shownPosition()).toHaveTextContent('1:00.3');
		});

		async function pass(milliseconds: number) {
			await vi.advanceTimersByTimeAsync(milliseconds);
			await tick();
		}

		it('follows a playing deck again that went there and back unseen while its position stood still for half a second', async () => {
			vi.useFakeTimers();
			const deckGoesTo = await seekAwayAndBack(65, { isPlaying: true });
			await deckGoesTo(60.1);

			await pass(500);
			await deckGoesTo(60.65);
			expect(shownPosition()).toHaveTextContent('1:00.6');
			await deckGoesTo(60.7);
			expect(shownPosition()).toHaveTextContent('1:00.7');
		});

		it('keeps showing the last seek when the earlier one lands while the position stood still', async () => {
			vi.useFakeTimers();
			const deckGoesTo = await seekAwayAndBack(65, { isPlaying: true });
			await deckGoesTo(60.1, false);

			await pass(500);
			await deckGoesTo(65, false);
			expect(shownPosition()).toHaveTextContent('1:00.0');
			await deckGoesTo(60.1);
			expect(shownPosition()).toHaveTextContent('1:00.1');
		});

		it('keeps showing the last seek for as long as a slow earlier seek takes while no load runs', async () => {
			vi.useFakeTimers();
			const deckGoesTo = await seekAwayAndBack(65, { isPlaying: true });
			await deckGoesTo(60, false);

			for (const position of [60.1, 60.6, 61.1, 61.6, 62.1]) {
				await pass(500);
				await deckGoesTo(position, false);
				expect(shownPosition()).toHaveTextContent('1:00.0');
			}
			await deckGoesTo(65, false);
			expect(shownPosition()).toHaveTextContent('1:00.0');

			await deckGoesTo(60.1);
			expect(shownPosition()).toHaveTextContent('1:00.1');
		});

		describe('while a load hangs, so the deck is never ready', () => {
			const hanging: Partial<DeckState> = {
				isPlaying: true,
				isReady: false,
				loadingFile: 'hang.wav'
			};

			it('follows a playing deck again that went there and back unseen', async () => {
				vi.useFakeTimers();
				const deckGoesTo = await seekAwayAndBack(65, hanging);
				await deckGoesTo(60.1, false);

				await pass(200);
				await deckGoesTo(60.3, false);
				await pass(800);
				await deckGoesTo(61.1, false);
				expect(shownPosition()).toHaveTextContent('1:01.1');
				await pass(100);
				await deckGoesTo(61.2, false);
				expect(shownPosition()).toHaveTextContent('1:01.2');
			});

			it('keeps showing the last seek while a quick earlier seek is on its way', async () => {
				vi.useFakeTimers();
				const deckGoesTo = await seekAwayAndBack(65, hanging);
				await deckGoesTo(60.1, false);

				await pass(200);
				await deckGoesTo(60.3, false);
				expect(shownPosition()).toHaveTextContent('1:00.0');
				await pass(100);
				await deckGoesTo(65, false);
				expect(shownPosition()).toHaveTextContent('1:00.0');
				await pass(1000);
				await deckGoesTo(66, false);
				expect(shownPosition()).toHaveTextContent('1:00.0');

				await deckGoesTo(60.1, false);
				expect(shownPosition()).toHaveTextContent('1:00.1');
				await deckGoesTo(60.4, false);
				expect(shownPosition()).toHaveTextContent('1:00.4');
			});
		});
	});

	it('shows the deck again when the seek failed', async () => {
		renderDeck(loaded, { onseek: vi.fn().mockRejectedValue(new Error('refused')) });
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '30' } });

		await fireEvent.change(slider, { target: { value: '30' } });

		await vi.waitFor(() => expect(screen.getByTestId('deck-position')).toHaveTextContent('1:05.4'));
	});

	it('follows the deck again half a second after it is ready, wherever it is then', async () => {
		vi.useFakeTimers();
		const { rerender } = renderDeck(loaded);
		const shownPosition = screen.getByTestId('deck-position');
		const pass = async (milliseconds: number) => {
			await vi.advanceTimersByTimeAsync(milliseconds);
			await tick();
		};
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '30' } });
		await fireEvent.change(slider, { target: { value: '30' } });

		await rerender({ deck: { ...loaded, isReady: false } });
		await pass(5000);
		expect(shownPosition).toHaveTextContent('0:30.0');

		await rerender({ deck: { ...loaded, position: 0 } });
		await pass(400);
		expect(shownPosition).toHaveTextContent('0:30.0');
		await pass(100);
		expect(shownPosition).toHaveTextContent('0:00.0');
	});

	it('stops waiting for a seek when the song is gone', async () => {
		const { rerender } = renderDeck(loaded);
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '30' } });
		await fireEvent.change(slider, { target: { value: '30' } });

		await rerender({ deck: empty });
		await rerender({ deck: { ...loaded, position: 2 } });

		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:02.0');
	});

	describe('stops waiting for a seek when a load took the place of the song', () => {
		async function seekTo(seconds: number) {
			const rendered = renderDeck(loaded);
			const slider = screen.getByRole('slider', { name: 'Position in the song' });
			await fireEvent.input(slider, { target: { value: String(seconds) } });
			await fireEvent.change(slider, { target: { value: String(seconds) } });
			return { ...rendered, slider };
		}

		it('a new song', async () => {
			const { rerender, slider } = await seekTo(30);

			await rerender({
				deck: {
					...loaded,
					song: { title: 'Next', artist: null },
					duration: 200,
					position: 0,
					loadId: 2
				}
			});

			expect(screen.getByTestId('deck-position')).toHaveTextContent('0:00.0');
			expect(slider).toHaveValue('0');
		});

		it('the same song, loaded again', async () => {
			const { rerender, slider } = await seekTo(30);

			await rerender({ deck: { ...loaded, position: 0, loadId: 2 } });

			expect(screen.getByTestId('deck-position')).toHaveTextContent('0:00.0');
			expect(slider).toHaveValue('0');
		});
	});

	it('moves the song you hear while the next one loads, which then starts at its beginning', async () => {
		const loading: DeckState = { ...loaded, isPlaying: true, isReady: false };
		const { onseek, rerender } = renderDeck(loading);
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		expect(slider).toBeEnabled();

		await fireEvent.input(slider, { target: { value: '30' } });
		await fireEvent.change(slider, { target: { value: '30' } });
		expect(onseek).toHaveBeenCalledExactlyOnceWith(30);

		await rerender({ deck: { ...loading, position: 30.1 } });
		await rerender({ deck: { ...loading, position: 31 } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:31.0');
		expect(slider).toHaveValue('31');

		await rerender({
			deck: { ...loaded, song: { title: 'Next', artist: null }, position: 0, loadId: 2 }
		});
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:00.0');
		expect(slider).toHaveValue('0');
	});

	it('keeps showing where a seek was asked when the song only starts to play', async () => {
		const { rerender } = renderDeck(loaded);
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '30' } });
		await fireEvent.change(slider, { target: { value: '30' } });

		await rerender({ deck: { ...loaded, isPlaying: true, position: 65.5, startedAt: 2000 } });

		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:30.0');
	});

	describe('the arrow keys on the position slider', () => {
		const slider = () => screen.getByRole('slider', { name: 'Position in the song' });
		const press = (key: string, init: KeyboardEventInit = {}) =>
			fireEvent.keyDown(slider(), { key, ...init });

		it('seeks 5 seconds on with ArrowRight and 5 seconds back with ArrowLeft', async () => {
			const { onseek, rerender } = renderDeck(loaded);

			await press('ArrowRight');
			expect(onseek).toHaveBeenLastCalledWith(70.4);
			expect(screen.getByTestId('deck-position')).toHaveTextContent('1:10.4');

			await rerender({ deck: { ...loaded, position: 70.4 } });
			await press('ArrowLeft');
			expect(onseek).toHaveBeenLastCalledWith(65.4);
			expect(onseek).toHaveBeenCalledTimes(2);
		});

		it('keeps the slider from also stepping by its own 0.1 seconds', async () => {
			renderDeck(loaded);

			const wasNotPrevented = await press('ArrowRight');

			expect(wasNotPrevented).toBe(false);
		});

		it('stops at the start of the song', async () => {
			const { onseek } = renderDeck({ ...loaded, position: 3 });

			await press('ArrowLeft');

			expect(onseek).toHaveBeenCalledExactlyOnceWith(0);
			expect(screen.getByTestId('deck-position')).toHaveTextContent('0:00.0');
		});

		it('stops at the end of the song', async () => {
			const { onseek } = renderDeck({ ...loaded, position: 177 });

			await press('ArrowRight');

			expect(onseek).toHaveBeenCalledExactlyOnceWith(180);
			expect(screen.getByTestId('deck-position')).toHaveTextContent('3:00.0');
		});

		it('goes on from where the last seek was asked to go until the deck has gone there', async () => {
			const { onseek, rerender } = renderDeck(loaded);

			await press('ArrowRight');
			await rerender({ deck: { ...loaded, position: 66 } });
			await press('ArrowRight');

			expect(onseek).toHaveBeenNthCalledWith(1, 70.4);
			expect(onseek).toHaveBeenNthCalledWith(2, 75.4);
		});

		it('seeks again for every press of a key that is held down', async () => {
			const { onseek } = renderDeck({ ...loaded, position: 10 });

			await press('ArrowRight');
			await press('ArrowRight', { repeat: true });
			await press('ArrowRight', { repeat: true });

			expect(onseek.mock.calls).toEqual([[15], [20], [25]]);
		});

		describe.each([
			['Shift', { shiftKey: true }, 1],
			['Ctrl', { ctrlKey: true }, 30]
		])('with %s held', (_name, modifier, step) => {
			it(`seeks ${step} second(s) on with ArrowRight and back with ArrowLeft`, async () => {
				const { onseek, rerender } = renderDeck({ ...loaded, position: 65 });

				await press('ArrowRight', modifier);
				expect(onseek).toHaveBeenLastCalledWith(65 + step);

				await rerender({ deck: { ...loaded, position: 65 + step } });
				await press('ArrowLeft', modifier);
				expect(onseek).toHaveBeenLastCalledWith(65);
				expect(onseek).toHaveBeenCalledTimes(2);
			});

			it('seeks again for every press of a key that is held down', async () => {
				const { onseek } = renderDeck({ ...loaded, position: 10 });

				await press('ArrowRight', modifier);
				await press('ArrowRight', { ...modifier, repeat: true });
				await press('ArrowRight', { ...modifier, repeat: true });

				expect(onseek.mock.calls).toEqual([[10 + step], [10 + 2 * step], [10 + 3 * step]]);
			});

			it('stops at the start of the song', async () => {
				const { onseek } = renderDeck({ ...loaded, position: step / 2 });

				await press('ArrowLeft', modifier);

				expect(onseek).toHaveBeenCalledExactlyOnceWith(0);
			});

			it('stops at the end of the song', async () => {
				const { onseek } = renderDeck({ ...loaded, position: 180 - step / 2 });

				await press('ArrowRight', modifier);

				expect(onseek).toHaveBeenCalledExactlyOnceWith(180);
			});

			it('keeps the slider from also stepping by its own 0.1 seconds', async () => {
				renderDeck(loaded);

				expect(await press('ArrowRight', modifier)).toBe(false);
			});
		});

		it.each([
			['Alt', { altKey: true }],
			['Meta', { metaKey: true }],
			['Ctrl and Shift', { ctrlKey: true, shiftKey: true }],
			['Shift and Alt', { shiftKey: true, altKey: true }],
			['Ctrl and Meta', { ctrlKey: true, metaKey: true }]
		])('seeks 5 seconds with %s held', async (_name, modifier) => {
			const { onseek } = renderDeck({ ...loaded, position: 65 });

			await press('ArrowLeft', modifier);
			await press('ArrowRight', modifier);

			expect(onseek.mock.calls).toEqual([[60], [65]]);
		});

		it.each(['ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'])(
			'leaves %s with Shift or Ctrl held to the slider',
			async (key) => {
				const { onseek } = renderDeck(loaded);

				expect(await press(key, { shiftKey: true }), 'Shift').toBe(true);
				expect(await press(key, { ctrlKey: true }), 'Ctrl').toBe(true);
				expect(onseek).not.toHaveBeenCalled();
			}
		);

		it('follows the deck again once it has gone there', async () => {
			const { rerender } = renderDeck(loaded);
			await press('ArrowRight');

			await rerender({ deck: { ...loaded, isPlaying: true, position: 70.5 } });
			await rerender({ deck: { ...loaded, isPlaying: true, position: 72 } });

			expect(screen.getByTestId('deck-position')).toHaveTextContent('1:12.0');
		});

		it('shows the deck again when the seek failed', async () => {
			renderDeck(loaded, { onseek: vi.fn().mockRejectedValue(new Error('refused')) });

			await press('ArrowRight');

			await vi.waitFor(() =>
				expect(screen.getByTestId('deck-position')).toHaveTextContent('1:05.4')
			);
		});

		it.each([
			['a playing', true],
			['a paused', false]
		])('does not play or pause %s deck', async (_name, isPlaying) => {
			const { onplay, onpause } = renderDeck({ ...loaded, isPlaying });

			await press('ArrowRight');
			await press('ArrowLeft');

			expect(onplay).not.toHaveBeenCalled();
			expect(onpause).not.toHaveBeenCalled();
		});

		it('keeps the slider role, and its minimum, maximum and value', async () => {
			const { rerender } = renderDeck(loaded);
			await press('ArrowRight');

			expect(slider()).toHaveAttribute('min', '0');
			expect(slider()).toHaveAttribute('max', '180');
			expect(slider()).toHaveValue('70.4');

			await rerender({ deck: { ...loaded, position: 70.4 } });
			expect(slider()).toHaveValue('70.4');
		});

		it('leaves the other keys to the slider', async () => {
			const { onseek } = renderDeck(loaded);

			for (const key of ['ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown']) {
				const wasNotPrevented = await press(key);
				expect(wasNotPrevented, key).toBe(true);
			}

			expect(onseek).not.toHaveBeenCalled();
		});

		it('seeks while the song fades out', async () => {
			vi.useFakeTimers();
			const { onseek } = renderDeck({ ...loaded, isPlaying: true });
			await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));

			await press('ArrowRight');

			expect(onseek).toHaveBeenCalledExactlyOnceWith(70.4);
		});
	});

	describe('the arrow keys while the window of the deck is in focus', () => {
		/** What the host puts in the page besides the deck, such as a text field or a menu. */
		const others: HTMLElement[] = [];
		const addToPage = <T extends HTMLElement>(element: T) => {
			others.push(element);
			return document.body.appendChild(element);
		};

		afterEach(() => {
			for (const element of others.splice(0)) element.remove();
		});

		/** A press on a plain part of the deck, such as the title bar, leaves the focus on the page. */
		const pressOnPage = (key: string, init: KeyboardEventInit = {}) =>
			fireEvent.keyDown(document.body, { key, ...init });

		it.each([
			['nothing', {}, 5],
			['Shift', { shiftKey: true }, 1],
			['Ctrl', { ctrlKey: true }, 30]
		])(
			'seeks with the arrow keys and %s held after a click on a plain part of the deck, by the steps of the slider',
			async (_name, modifier, step) => {
				const { onseek, rerender } = renderDeck({ ...loaded, position: 65 });
				await fireEvent.pointerDown(screen.getByTestId('deck-title'));

				expect(await pressOnPage('ArrowRight', modifier)).toBe(false);
				expect(onseek).toHaveBeenLastCalledWith(65 + step);
				await rerender({ deck: { ...loaded, position: 65 + step } });
				expect(await pressOnPage('ArrowLeft', modifier)).toBe(false);
				expect(onseek).toHaveBeenLastCalledWith(65);
				expect(onseek).toHaveBeenCalledTimes(2);
			}
		);

		it.each([
			['the volume fader', () => screen.getByRole('slider', { name: 'Volume' })],
			['Pause', () => screen.getByRole('button', { name: 'Pause' })],
			['Fade out', () => screen.getByRole('button', { name: 'Fade out' })],
			[
				'the reset of the volume',
				() => screen.getByRole('button', { name: 'Reset volume to 0 dB' })
			]
		])('seeks with the arrow keys while %s has the focus', async (_name, control) => {
			const { onseek, onvolume } = renderDeck({ ...loaded, isPlaying: true });
			control().focus();

			expect(await fireEvent.keyDown(control(), { key: 'ArrowRight' })).toBe(false);
			expect(await fireEvent.keyDown(control(), { key: 'ArrowLeft' })).toBe(false);

			expect(onseek.mock.calls).toEqual([[70.4], [65.4]]);
			expect(onvolume).not.toHaveBeenCalled();
		});

		it('leaves ArrowUp and ArrowDown to the volume fader, which changes the volume with them', async () => {
			const { onseek } = renderDeck(loaded);
			const fader = screen.getByRole('slider', { name: 'Volume' });
			fader.focus();

			expect(await fireEvent.keyDown(fader, { key: 'ArrowUp' })).toBe(true);
			expect(await fireEvent.keyDown(fader, { key: 'ArrowDown' })).toBe(true);
			expect(onseek).not.toHaveBeenCalled();
		});

		it('seeks once for a press on the position slider', async () => {
			const { onseek } = renderDeck(loaded);
			const slider = screen.getByRole('slider', { name: 'Position in the song' });
			slider.focus();

			await fireEvent.keyDown(slider, { key: 'ArrowRight' });

			expect(onseek).toHaveBeenCalledExactlyOnceWith(70.4);
		});

		it('does nothing while another window is in focus, and seeks again once the deck is', async () => {
			const { onseek, rerender } = renderDeck(loaded, { inFocus: false });

			expect(await pressOnPage('ArrowRight')).toBe(true);
			expect(await pressOnPage('ArrowLeft')).toBe(true);
			expect(onseek).not.toHaveBeenCalled();

			await rerender({ inFocus: true });
			await pressOnPage('ArrowRight');
			expect(onseek).toHaveBeenCalledExactlyOnceWith(70.4);
		});

		it('seeks only the deck in focus when there are two', async () => {
			const outOfFocus = renderDeck(loaded, { inFocus: false });
			const inFocus = renderDeck({ ...loaded, position: 10 }, { inFocus: true });

			await pressOnPage('ArrowRight');

			expect(outOfFocus.onseek).not.toHaveBeenCalled();
			expect(inFocus.onseek).toHaveBeenCalledExactlyOnceWith(15);
		});

		it.each([
			['a text field', () => Object.assign(document.createElement('input'), { type: 'text' })],
			['a search field', () => Object.assign(document.createElement('input'), { type: 'search' })],
			['a text area', () => document.createElement('textarea')],
			['a list to pick from', () => document.createElement('select')]
		])('leaves the arrow keys to %s that has the focus', async (_name, createField) => {
			const { onseek } = renderDeck(loaded);
			const field = addToPage(createField());
			field.focus();

			expect(await fireEvent.keyDown(field, { key: 'ArrowRight' })).toBe(true);
			expect(await fireEvent.keyDown(field, { key: 'ArrowLeft', shiftKey: true })).toBe(true);
			expect(onseek).not.toHaveBeenCalled();
		});

		it.each([
			['a menu', { role: 'menu' }],
			['a dialog', { 'aria-modal': 'true' }]
		])('does nothing while %s is open', async (_name, attributes) => {
			const { onseek } = renderDeck(loaded);
			const opened = addToPage(document.createElement('div'));
			for (const [name, value] of Object.entries(attributes)) opened.setAttribute(name, value);

			expect(await pressOnPage('ArrowRight')).toBe(true);
			expect(onseek).not.toHaveBeenCalled();

			opened.remove();
			await pressOnPage('ArrowRight');
			expect(onseek).toHaveBeenCalledExactlyOnceWith(70.4);
		});

		it.each([
			['an empty deck', empty],
			['a deck without the length of its song', { ...loaded, duration: 0 }],
			['a deck without an audio engine', undefined],
			['a deck that could not start', { ...empty, startFailed: true }]
		])('does nothing on %s', async (_name, deck) => {
			const { onseek } = renderDeck(deck);

			expect(await pressOnPage('ArrowRight')).toBe(true);
			expect(onseek).not.toHaveBeenCalled();
		});

		it('leaves the other keys alone', async () => {
			const { onseek } = renderDeck(loaded);

			for (const key of ['ArrowUp', 'ArrowDown', 'Home', 'End', ' ', 'a']) {
				expect(await pressOnPage(key), key).toBe(true);
			}
			expect(onseek).not.toHaveBeenCalled();
		});
	});

	describe('while it fades out', () => {
		const playing: DeckState = { ...loaded, isPlaying: true };

		async function pass(milliseconds: number) {
			await vi.advanceTimersByTimeAsync(milliseconds);
			await tick();
		}

		async function startFade(extra: Record<string, unknown> = {}) {
			vi.useFakeTimers();
			const rendered = renderDeck(playing, extra);
			await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));
			return rendered;
		}

		it('counts the time left down to the end of the fade, not to the end of the song', async () => {
			await startFade();

			expect(remaining()).toHaveTextContent('-0:03.0');
			await pass(1000);
			expect(remaining()).toHaveTextContent('-0:02.0');
			await pass(2000);
			expect(remaining()).toHaveTextContent('-0:00.0');
			expect(screen.getByTestId('deck-position')).toHaveTextContent('1:05.4');
			expect(screen.getByTestId('deck-duration')).toHaveTextContent('3:00.0');
		});

		it('counts the fade the host was asked for', async () => {
			await startFade({ fadeOutMs: 1500 });

			expect(remaining()).toHaveTextContent('-0:01.5');
		});

		it('asks the host once, and no second fade starts over it', async () => {
			const { onfadeout } = await startFade();

			expect(screen.getByRole('button', { name: 'Fade out' })).toBeDisabled();
			await pass(1000);
			expect(onfadeout).toHaveBeenCalledOnce();
			expect(remaining()).toHaveTextContent('-0:02.0');
		});

		/** A paused song has yet to start when the fade is asked for. The deck says so a moment later. */
		async function startPausedFade() {
			vi.useFakeTimers();
			const rendered = renderDeck(loaded);
			await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));
			return rendered;
		}

		const started: DeckState = { ...playing, startedAt: 2000 };

		it('counts the fade of a paused song down from the click, before and after it plays', async () => {
			const { rerender } = await startPausedFade();

			expect(remaining()).toHaveTextContent('-0:03.0');
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeDisabled();
			await pass(200);
			await rerender({ deck: { ...loaded, volume: 0.5 } });
			await rerender({ deck: started });
			await pass(800);

			expect(remaining()).toHaveTextContent('-0:02.0');
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeDisabled();
		});

		it('shows the time left in the song again when the fade of a paused song is paused', async () => {
			const { rerender } = await startPausedFade();
			await rerender({ deck: started });
			await pass(1000);

			await rerender({ deck: { ...loaded, startedAt: 2000 } });

			expect(remaining()).toHaveTextContent('-1:54.6');
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeEnabled();
		});

		it('gives a paused song its time left back when the deck never starts it', async () => {
			await startPausedFade();

			await pass(4000);

			expect(remaining()).toHaveTextContent('-1:54.6');
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeEnabled();
		});

		it('shows the time left in the song again when a pause drops the fade', async () => {
			const { rerender } = await startFade();
			await pass(1000);

			await rerender({ deck: loaded });

			expect(remaining()).toHaveTextContent('-1:54.6');
			await rerender({ deck: playing });
			expect(remaining()).toHaveTextContent('-1:54.6');
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeEnabled();
		});

		it('shows the time left in the song that replaces the fading one, which can fade out too', async () => {
			const { onfadeout, rerender } = await startFade();
			await pass(1000);

			await rerender({
				deck: { ...playing, song: { title: 'Next', artist: null }, position: 0, startedAt: 2000 }
			});

			expect(remaining()).toHaveTextContent('-3:00.0');
			await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));
			expect(onfadeout).toHaveBeenCalledTimes(2);
			expect(remaining()).toHaveTextContent('-0:03.0');
		});

		it('shows the time left in the song when the fading song is replaced by itself', async () => {
			const { rerender } = await startFade();
			await pass(1000);

			await rerender({ deck: { ...playing, position: 0, startedAt: 2000 } });

			expect(remaining()).toHaveTextContent('-3:00.0');
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeEnabled();
		});

		it('shows an empty deck once the fade has emptied it', async () => {
			const { rerender } = await startFade();
			await pass(3000);

			await rerender({ deck: empty });

			expect(remaining()).toHaveTextContent('-0:00.0');
		});

		it('gives the song back its time left when the deck still plays a second after the fade', async () => {
			await startFade();

			await pass(3000);
			expect(remaining()).toHaveTextContent('-0:00.0');
			await pass(1000);

			expect(remaining()).toHaveTextContent('-1:54.6');
		});
	});

	it('draws the labels of the times in a tone that reads on the panel', () => {
		renderDeck(loaded);

		for (const label of ['Pos', 'Dur', 'Rem']) {
			expect(screen.getByText(label)).toHaveClass('text-primary-300');
		}
	});

	describe('the volume fader', () => {
		const fader = () => screen.getByRole('slider', { name: 'Volume' });
		const label = () => screen.getByTestId('deck-volume');

		it('shows the volume in dB, and no percent', async () => {
			const { container, rerender } = renderDeck(loaded);
			expect(label()).toHaveTextContent('0.0 dB');

			await rerender({ deck: { ...loaded, volume: 0.5 } });
			expect(label()).toHaveTextContent('-6.0 dB');
			await rerender({ deck: { ...loaded, volume: 1.2 } });
			expect(label()).toHaveTextContent('+1.6 dB');
			await rerender({ deck: { ...loaded, volume: MAX_GAIN } });
			expect(label()).toHaveTextContent('+3.0 dB');
			await rerender({ deck: { ...loaded, volume: 0 } });
			expect(label()).toHaveTextContent('-inf');
			expect(container.textContent).not.toContain('%');
		});

		it('writes the dB the way the language does', () => {
			const languages = vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			try {
				renderDeck({ ...loaded, volume: 0.5 });

				expect(label()).toHaveTextContent('-6,0 dB');
				expect(screen.getByRole('button', { name: 'Volume terugzetten op 0 dB' })).toBeVisible();
			} finally {
				languages.mockRestore();
			}
		});

		it('tells a screen reader the volume in dB', async () => {
			const { rerender } = renderDeck({ ...loaded, volume: 0.5 });

			expect(fader()).toHaveAttribute('aria-valuetext', '-6.0 dB');
			await rerender({ deck: { ...loaded, volume: 0 } });
			expect(fader()).toHaveAttribute('aria-valuetext', '-inf');
		});

		it('tells a screen reader that the fader is upright', () => {
			renderDeck(loaded);

			expect(fader()).toHaveAttribute('aria-orientation', 'vertical');
		});

		it('puts the fader where its law has the volume: 0 dB three quarters up', async () => {
			const { rerender } = renderDeck(loaded);
			expect(fader()).toHaveValue('0.75');

			await rerender({ deck: { ...loaded, volume: 0 } });
			expect(fader()).toHaveValue('0');
			await rerender({ deck: { ...loaded, volume: MAX_GAIN } });
			expect(fader()).toHaveValue('1');
		});

		it('sets the gain the fader law has for the position of the fader', async () => {
			const { onvolume } = renderDeck(loaded);

			await fireEvent.input(fader(), { target: { value: '0.4' } });
			await fireEvent.input(fader(), { target: { value: '1' } });
			await fireEvent.input(fader(), { target: { value: '0' } });

			expect(onvolume).toHaveBeenCalledTimes(3);
			expect(onvolume.mock.calls[0][0]).toBeCloseTo(10 ** (-15 / 20), 10);
			expect(onvolume).toHaveBeenNthCalledWith(2, MAX_GAIN);
			expect(onvolume).toHaveBeenNthCalledWith(3, 0);
		});

		it('goes back to 0 dB with the reset button', async () => {
			const { onvolume } = renderDeck({ ...loaded, volume: 0.3 });

			await fireEvent.click(screen.getByRole('button', { name: 'Reset volume to 0 dB' }));

			expect(onvolume).toHaveBeenCalledExactlyOnceWith(1);
		});

		it('goes back to 0 dB with a double-click on the fader', async () => {
			const { onvolume } = renderDeck({ ...loaded, volume: 0.3 });

			await fireEvent.dblClick(fader());

			expect(onvolume).toHaveBeenCalledExactlyOnceWith(1);
		});
	});

	it('warns while a playing song nears its end', async () => {
		const { rerender } = renderDeck({ ...loaded, isPlaying: true, position: 155 });
		expect(remaining()).toHaveClass('text-secondary-400');

		await rerender({ deck: { ...loaded, isPlaying: true, position: 175 } });
		expect(remaining()).toHaveClass('text-danger-400');

		await rerender({ deck: { ...loaded, position: 175 } });
		expect(remaining()).not.toHaveClass('text-danger-400');
		expect(remaining()).not.toHaveClass('text-secondary-400');
	});

	it('says it is buffering', () => {
		renderDeck({ ...loaded, isPlaying: true, isBuffering: true });

		expect(screen.getByText('Buffering')).toBeInTheDocument();
	});

	it('says it is buffering in the row of the title, which is taller, so no control moves', async () => {
		const { rerender } = renderDeck({ ...loaded, isPlaying: true });
		const titleRow = screen.getByText('Song Title').parentElement!.parentElement!;
		const rows = () => [...titleRow.parentElement!.children];
		const rowsBefore = rows();

		await rerender({ deck: { ...loaded, isPlaying: true, isBuffering: true } });

		expect(titleRow).toContainElement(screen.getByText('Buffering'));
		expect(titleRow).toHaveClass('items-start');
		expect(rows()).toEqual(rowsBefore);
	});

	it('keeps the line of the artist for a song without one, so the times stay where they are', () => {
		renderDeck({ ...loaded, song: { title: 'Song Title', artist: null } });

		const artistLine = screen.getByTestId('deck-title').nextElementSibling!;
		expect(artistLine.textContent).toBe('\u00a0');
	});

	it('has no message line: the window shows its messages over it', () => {
		renderDeck(loaded, { loadError: "Couldn't load a.mp3" });

		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.queryByText("Couldn't load a.mp3")).toBeNull();
	});

	describe('while a file loads', () => {
		const playing: DeckState = { ...loaded, isPlaying: true };
		const title = () => screen.getByTestId('deck-title');
		const nextLine = () => screen.getByTestId('deck-loading-next');

		async function pass(milliseconds: number) {
			await vi.advanceTimersByTimeAsync(milliseconds);
			await tick();
		}

		function renderLoading(deck: DeckState) {
			vi.useFakeTimers();
			return renderDeck(deck);
		}

		it('says on an empty deck which file it loads, where the title comes, after half a second', async () => {
			renderLoading({ ...empty, loadingFile: 'slow.mp3' });

			await pass(499);
			expect(title()).toHaveTextContent('Drop a song here');
			await pass(1);
			expect(title()).toHaveTextContent('Loading slow.mp3');
			expect(nextLine().textContent).toBe('\u00a0');
		});

		it('says on a small line which file loads next, and keeps the song and its controls', async () => {
			renderLoading({ ...playing, loadingFile: 'next.mp3' });

			await pass(500);

			expect(nextLine()).toHaveTextContent('Loading next: next.mp3');
			expect(title()).toHaveTextContent('Song Title');
			expect(screen.getByText('The Artist')).toBeInTheDocument();
			expect(screen.getByRole('button', { name: 'Pause' })).toBeEnabled();
			expect(screen.getByRole('button', { name: 'Fade out' })).toBeEnabled();
			expect(screen.getByRole('slider', { name: 'Position in the song' })).toBeEnabled();
		});

		it.each([
			['before the title of an empty deck', empty, title],
			['before the line of a deck with a song', playing, nextLine]
		])(
			'turns a spinner %s, which stands still for who wants less motion',
			async (_, deck, line) => {
				renderLoading({ ...deck, loadingFile: 'slow.mp3' });
				await pass(499);
				expect(screen.queryByTestId('deck-spinner')).toBeNull();

				await pass(1);

				const spinner = screen.getByTestId('deck-spinner');
				expect(line().firstElementChild).toBe(spinner);
				// Only the circle turns, inside the drawing: a box that turns wobbles.
				const ring = spinner.querySelector('circle');
				expect(ring).toHaveClass('origin-center', 'animate-spin', 'motion-reduce:animate-none');
				expect(spinner).not.toHaveClass('animate-spin');
				expect(spinner).toHaveAttribute('aria-hidden', 'true');
				expect(spinner).toHaveTextContent('');
			}
		);

		it('shows nothing for a load that is ready within half a second', async () => {
			const { rerender } = renderLoading({ ...empty, loadingFile: 'quick.mp3' });

			await pass(499);
			await rerender({ deck: loaded });
			await pass(1000);

			expect(screen.queryByText(/Loading/)).toBeNull();
		});

		it.each([
			['the song is ready', loaded, 'Song Title'],
			['the load fails', empty, 'Drop a song here']
		])('goes when %s', async (_, after, titleAfter) => {
			const { rerender } = renderLoading({ ...empty, loadingFile: 'slow.mp3' });
			await pass(500);

			await rerender({ deck: after });

			expect(title()).toHaveTextContent(titleAfter);
			expect(screen.queryByText(/Loading/)).toBeNull();
			expect(screen.queryByTestId('deck-spinner')).toBeNull();
		});

		it('goes when another load takes its place, which shows after its own half second', async () => {
			const { rerender } = renderLoading({ ...playing, loadingFile: 'first.mp3' });
			await pass(500);

			await rerender({ deck: { ...playing, loadingFile: 'second.mp3' } });
			expect(nextLine().textContent).toBe('\u00a0');
			await pass(499);
			expect(nextLine().textContent).toBe('\u00a0');
			await pass(1);
			expect(nextLine()).toHaveTextContent('Loading next: second.mp3');
		});

		it('waits its half second from the start of the load, also while the song plays on', async () => {
			const { rerender } = renderLoading({ ...playing, loadingFile: 'next.mp3' });

			for (let i = 1; i <= 15; i++) {
				await pass(34);
				await rerender({
					deck: { ...playing, position: 65.4 + i * 0.034, loadingFile: 'next.mp3' }
				});
			}

			expect(nextLine()).toHaveTextContent('Loading next: next.mp3');
		});

		it('says it in place of the artist in a deck too narrow for one more line', async () => {
			vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(126);
			const { rerender } = renderLoading({ ...playing, loadingFile: 'next.mp3' });
			const artist = screen.getByTestId('deck-artist');
			expect(artist).toHaveTextContent('The Artist');

			await pass(500);
			expect(artist.textContent?.trim()).toBe('Loading next: next.mp3');
			expect(artist).toContainElement(screen.getByTestId('deck-spinner'));
			expect(nextLine().textContent).toBe('\u00a0');

			await rerender({ deck: playing });
			expect(artist.textContent?.trim()).toBe('The Artist');
		});

		it('keeps its line while nothing loads, so the deck keeps its height when it comes and goes', () => {
			renderDeck(loaded);

			expect(nextLine().textContent).toBe('\u00a0');
			expect(nextLine()).toHaveClass('truncate');
			expect(title()).toHaveClass('truncate');
		});

		it.each([
			['an empty deck', empty],
			['a deck with a song', playing]
		])('moves nothing on %s: only the text of a line and its spinner change', async (_, deck) => {
			const { container, rerender } = renderLoading(deck);
			const spinnerParts = '[data-testid="deck-spinner"], [data-testid="deck-spinner"] *';
			const elements = () => [...container.querySelectorAll(`*:not(${spinnerParts})`)];
			const classes = () => elements().map((element) => element.getAttribute('class'));
			const elementsBefore = elements();
			const classesBefore = classes();

			await rerender({ deck: { ...deck, loadingFile: 'slow.mp3' } });
			await pass(500);
			expect(screen.getByText(/Loading/)).toBeInTheDocument();
			expect(elements()).toEqual(elementsBefore);
			expect(classes()).toEqual(classesBefore);

			await rerender({ deck });
			expect(screen.queryByText(/Loading/)).toBeNull();
			expect(screen.queryByTestId('deck-spinner')).toBeNull();
			expect(elements()).toEqual(elementsBefore);
			expect(classes()).toEqual(classesBefore);
		});
	});

	it('says so when the app has no audio engine', () => {
		renderDeck(undefined);

		expect(screen.getByText("No audio engine, so the deck can't play")).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: 'Play' })).toBeNull();
	});

	it('says so when only this deck could not start, until it does', async () => {
		const { rerender } = renderDeck({ ...empty, startFailed: true });

		expect(screen.getByText("This deck couldn't start, so it can't play")).toBeInTheDocument();
		expect(screen.queryByText("No audio engine, so the deck can't play")).toBeNull();
		expect(screen.queryByRole('button', { name: 'Play' })).toBeNull();
		await rerender({ deck: empty });

		expect(screen.queryByText("This deck couldn't start, so it can't play")).toBeNull();
		expect(screen.getByRole('button', { name: 'Play' })).toBeInTheDocument();
	});
});
