import { fakeHostApi } from '@streamline/components/testing';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import messages from '../public/messages/en.json';
import App from './App.svelte';

const DECK = 'streamline:deck@1';
const SONG = { id: 'a', title: 'Jingle', artist: null, album: null };

function openWindow() {
	const fake = fakeHostApi({ messages: { en: messages } });
	fake.setState('deck-1', DECK, { currentSong: SONG, isPlaying: false });
	render(App, { hostApi: fake.hostApi });
	const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
	return { ...fake, click };
}

describe('the window with the decks', () => {
	it('plays the deck, and then pauses it', async () => {
		const { commands, setState, click } = openWindow();
		screen.getByText('Jingle');

		await click('Play');
		setState('deck-1', DECK, { isPlaying: true });
		await tick();
		await click('Pause');

		expect(commands).toMatchObject([
			{ instance: 'deck-1', command: 'play' },
			{ instance: 'deck-1', command: 'pause' }
		]);
	});

	it('says so when the deck refuses', async () => {
		const { answer, toasts, click } = openWindow();
		answer(DECK, 'play', () => {
			throw new Error('nothing to play');
		});
		vi.spyOn(console, 'error').mockImplementation(() => {});

		await click('Play');

		await vi.waitFor(() =>
			expect(toasts).toEqual([{ kind: 'error', text: "The deck can't do that now." }])
		);
	});

	it('takes the song out only after a yes', async () => {
		const { hostApi, commands, click } = openWindow();

		await click('Take the song out');
		expect(commands).toEqual([]);

		vi.spyOn(hostApi, 'ask').mockResolvedValue(true);
		await click('Take the song out');

		await vi.waitFor(() => expect(commands).toMatchObject([{ command: 'eject' }]));
	});
});
