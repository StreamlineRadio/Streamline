import { fakeHostApi } from '@streamline/components/testing';
import { render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { it } from 'vitest';
import messages from '../public/messages/en.json';
import App from './App.svelte';

const SOURCE = 'streamline:now-playing-source@1';

it('shows the song that started last, and says so when nothing plays', async () => {
	const { hostApi, setState } = fakeHostApi({ messages: { en: messages } });
	render(App, { hostApi });
	const nowPlaying = { title: 'Jingle', artist: 'Alice', album: null };
	// The state reaches the window a moment later, as in Streamline.
	await tick();
	screen.getByText('Nothing is playing');

	setState('deck-1', SOURCE, { nowPlaying, isPlaying: true, lastStartedAt: 1 });
	setState('deck-2', SOURCE, {
		nowPlaying: { title: 'News', artist: 'Bob', album: null },
		isPlaying: true,
		lastStartedAt: 2
	});
	await tick();
	screen.getByText('News');

	setState('deck-2', SOURCE, { isPlaying: false });
	await tick();
	screen.getByText('Jingle');
	screen.getByText('Alice');
});
