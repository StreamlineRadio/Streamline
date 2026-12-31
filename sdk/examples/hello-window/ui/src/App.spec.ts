import { fakeHostApi } from '@streamline/components/testing';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import messages from '../public/messages/en.json';
import App from './App.svelte';

const DECK = 'streamline:deck@1';
const SONG = { id: 'a', title: 'Jingle', artist: null, album: null };

async function openWindow() {
	const fake = fakeHostApi({ messages: { en: messages } });
	fake.setState('deck-1', DECK, { currentSong: SONG, isPlaying: false });
	render(App, { hostApi: fake.hostApi });
	// The state reaches the window a moment later, as in Streamline.
	await tick();
	const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
	return { ...fake, click };
}

describe('the window with the decks', () => {
	it('plays the deck, and then pauses it', async () => {
		const { commands, setState, click } = await openWindow();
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
		const { answer, toasts, click } = await openWindow();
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
		const { hostApi, commands, click } = await openWindow();

		await click('Take the song out');
		expect(commands).toEqual([]);

		vi.spyOn(hostApi, 'ask').mockResolvedValue(true);
		await click('Take the song out');

		await vi.waitFor(() => expect(commands).toMatchObject([{ command: 'eject' }]));
	});
});
