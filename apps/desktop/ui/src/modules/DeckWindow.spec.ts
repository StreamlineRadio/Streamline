import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import DeckWindow from './DeckWindow.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		deckLoadFile: vi.fn(),
		deckPlay: vi.fn(),
		deckPause: vi.fn(),
		deckSeek: vi.fn(),
		deckSetVolume: vi.fn(),
		deckFadeOut: vi.fn()
	},
	channels: [] as Array<{ onmessage: (payload: unknown) => void }>
}));

vi.mock('../lib/bindings', () => ({ commands }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
		constructor() {
			channels.push(this);
		}
	}
}));

const DECK = 'streamline:deck@1';

const deckState = {
	currentSong: { id: null, title: 'Fixture', artist: null, album: null },
	duration: 3,
	isReady: true,
	isPlaying: false,
	isBuffering: false,
	volume: 1,
	acceptsFromQueue: false,
	lastStartedAt: null,
	position: 0
};

let seq = 0;
const sequenced = (message: Record<string, unknown>) =>
	({ epoch: 1, seq: ++seq, ...message }) as StoreMessage;

type Entry = { instance: string; interface: string; state: Record<string, unknown> };

async function connectedStore(
	entries: Entry[] = [{ instance: 'deck', interface: DECK, state: deckState }]
) {
	const store = new HostStore();
	await store.connect();
	seq = 0;
	hostSends([sequenced({ kind: 'snapshot', entries })]);
	return store;
}

function hostSends(messages: StoreMessage[]) {
	channels.at(-2)?.onmessage(messages);
}

function dropPayload(payload: unknown) {
	hostSends([
		sequenced({
			kind: 'event',
			instance: 'host',
			interface: 'streamline:file-drop@1',
			event: 'dropped',
			payload
		})
	]);
}

function drop(paths: string[], x: number, y: number, shift = false) {
	dropPayload({ paths, x, y, shift });
}

describe('DeckWindow', () => {
	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
	});

	it('shows the deck the host published', async () => {
		render(DeckWindow, { store: await connectedStore() });

		expect(screen.getByText('Fixture')).toBeInTheDocument();
		expect(screen.getByTestId('deck-duration')).toHaveTextContent('0:03.0');
	});

	it('says there is no engine when the host published no deck', async () => {
		render(DeckWindow, { store: await connectedStore([]) });

		expect(screen.getByText("No audio engine, so the deck can't play")).toBeInTheDocument();
	});

	it('drives the deck through the host commands', async () => {
		render(DeckWindow, { store: await connectedStore() });

		await fireEvent.click(screen.getByRole('button', { name: 'Play' }));
		await fireEvent.change(screen.getByRole('slider', { name: 'Position in the song' }), {
			target: { value: '1.5' }
		});
		await fireEvent.input(screen.getByRole('slider', { name: 'Volume' }), {
			target: { value: '1' }
		});

		expect(commands.deckPlay).toHaveBeenCalledOnce();
		expect(commands.deckSeek).toHaveBeenCalledExactlyOnceWith(1.5);
		expect(commands.deckSetVolume).toHaveBeenCalledExactlyOnceWith(10 ** (3 / 20));
	});

	it('shows the position of the deck again when the host refuses a seek', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.deckSeek.mockRejectedValue('refused');
		render(DeckWindow, { store: await connectedStore() });
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '1.5' } });

		await fireEvent.change(slider, { target: { value: '1.5' } });

		await vi.waitFor(() => expect(screen.getByTestId('deck-position')).toHaveTextContent('0:00.0'));
		expect(warn).toHaveBeenCalledWith('the deck refused', 'refused');
		warn.mockRestore();
	});

	it('keeps showing where a seek was asked when a load fails, which leaves the seek alone', async () => {
		render(DeckWindow, { store: await connectedStore() });
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '1.5' } });
		await fireEvent.change(slider, { target: { value: '1.5' } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:01.5');

		hostSends([
			sequenced({
				kind: 'event',
				instance: 'deck',
				interface: DECK,
				event: 'loadFailed',
				payload: { reason: 'empty', file: 'empty.mp3' }
			})
		]);
		await tick();

		expect(screen.getByRole('alert')).toBeInTheDocument();
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:01.5');
	});

	it('pauses and fades out a playing song over 3 seconds', async () => {
		render(DeckWindow, {
			store: await connectedStore([
				{ instance: 'deck', interface: DECK, state: { ...deckState, isPlaying: true } }
			])
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Pause' }));

		expect(commands.deckFadeOut).toHaveBeenCalledExactlyOnceWith(3000);
		expect(commands.deckPause).toHaveBeenCalledOnce();
	});

	it('moves the position as the host plays the song', async () => {
		render(DeckWindow, { store: await connectedStore() });

		channels
			.at(-1)
			?.onmessage([{ instance: 'deck', interface: DECK, field: 'position', value: 1.2 }]);
		await tick();

		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:01.2');
	});

	it('shows the level of the deck in its meter', async () => {
		const { container } = render(DeckWindow, {
			store: await connectedStore([
				{ instance: 'deck', interface: DECK, state: deckState },
				{
					instance: 'node-1',
					interface: 'streamline:meters@1',
					state: { peak: [1, 1], rms: [0.1, 0] }
				}
			])
		});

		const fill = container.querySelector('[data-channel="0"] .meter-fill') as HTMLElement;
		expect(fill.getAttribute('style')).toMatch(/inset\(33\.3\d*% /);
	});

	it('shows why a load failed until it is dismissed', async () => {
		render(DeckWindow, { store: await connectedStore() });

		hostSends([
			sequenced({
				kind: 'event',
				instance: 'deck',
				interface: DECK,
				event: 'loadFailed',
				payload: { reason: 'empty', file: 'empty.mp3' }
			})
		]);
		await tick();
		expect(screen.getByRole('alert')).toHaveTextContent(
			"Couldn't load empty.mp3: the file is empty."
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
		expect(screen.queryByRole('alert')).toBeNull();
	});

	describe('the message of a failed load', () => {
		const patchSong = (currentSong: unknown) =>
			sequenced({ kind: 'patch', instance: 'deck', interface: DECK, changes: { currentSong } });
		const songNamed = (title: string) => ({ id: title, title, artist: null, album: null });
		const loadFailed = (file: string) =>
			sequenced({
				kind: 'event',
				instance: 'deck',
				interface: DECK,
				event: 'loadFailed',
				payload: { reason: 'missing', file }
			});

		it('goes away once another song is in the deck, and stays away when that song ends', async () => {
			render(DeckWindow, { store: await connectedStore() });
			hostSends([loadFailed('gone.mp3')]);
			await tick();
			expect(screen.getByRole('alert')).toHaveTextContent(/gone\.mp3/);

			hostSends([patchSong(songNamed('From the library'))]);
			await tick();
			expect(screen.queryByRole('alert')).toBeNull();

			hostSends([patchSong(null)]);
			await tick();
			expect(screen.queryByRole('alert')).toBeNull();
		});

		it('stays when the song that was in the deck ends', async () => {
			render(DeckWindow, { store: await connectedStore() });

			hostSends([loadFailed('gone.mp3'), patchSong(null)]);
			await tick();

			expect(screen.getByRole('alert')).toHaveTextContent(/gone\.mp3/);
		});

		it('shows when an earlier song got into the deck right before it', async () => {
			render(DeckWindow, { store: await connectedStore() });

			hostSends([patchSong(songNamed('Earlier')), loadFailed('gone.mp3')]);
			await tick();

			expect(screen.getByRole('alert')).toHaveTextContent(/gone\.mp3/);
		});
	});

	it('loads the first file dropped on it', async () => {
		const { container } = render(DeckWindow, { store: await connectedStore() });
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));

		drop(['/music/a.wav', '/music/b.wav'], 40, 30);

		expect(document.elementFromPoint).toHaveBeenCalledWith(40, 30);
		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('/music/a.wav', false);
	});

	it('replaces the song when a file is dropped with Shift held', async () => {
		const { container } = render(DeckWindow, {
			store: await connectedStore([
				{ instance: 'deck', interface: DECK, state: { ...deckState, isPlaying: true } }
			])
		});
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));

		drop(['/music/a.wav'], 40, 30, true);

		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('/music/a.wav', true);
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('asks a paused deck to play a file dropped with Shift held at once', async () => {
		const { container } = render(DeckWindow, {
			store: await connectedStore([{ instance: 'deck', interface: DECK, state: deckState }])
		});
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));

		drop(['/music/a.wav'], 40, 30, true);

		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('/music/a.wav', true);
	});

	it('keeps the song and says in the deck why a replacement failed to load', async () => {
		const { container } = render(DeckWindow, {
			store: await connectedStore([
				{ instance: 'deck', interface: DECK, state: { ...deckState, isPlaying: true } }
			])
		});
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));

		drop(['/music/empty.mp3'], 40, 30, true);
		hostSends([
			sequenced({
				kind: 'event',
				instance: 'deck',
				interface: DECK,
				event: 'loadFailed',
				payload: { reason: 'empty', file: 'empty.mp3' }
			})
		]);

		expect(await screen.findByRole('alert')).toHaveTextContent(
			"Couldn't load empty.mp3: the file is empty."
		);
		expect(screen.getByText('Fixture')).toBeInTheDocument();
		expect(screen.getByRole('button', { name: 'Pause' })).toBeEnabled();
	});

	it('says in the deck why a file dropped on a playing deck did not load', async () => {
		commands.deckLoadFile.mockRejectedValue({ kind: 'playing' });
		const { container } = render(DeckWindow, {
			store: await connectedStore([
				{ instance: 'deck', interface: DECK, state: { ...deckState, isPlaying: true } }
			])
		});
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));

		drop(['/music/a.wav'], 40, 30);

		expect(await screen.findByRole('alert')).toHaveTextContent(
			"The deck is playing, so it won't load another song. Pause the song or fade it out first, or hold Shift while you drop a song to replace it."
		);
		expect(screen.getByText('Fixture')).toBeInTheDocument();
	});

	it('warns in the console, not in the deck, when the host refuses a drop for another reason', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.deckLoadFile.mockRejectedValue({ kind: 'notDropped' });
		const { container } = render(DeckWindow, { store: await connectedStore() });
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));

		drop(['/music/a.wav'], 40, 30);

		await vi.waitFor(() =>
			expect(warn).toHaveBeenCalledWith('the deck refused', { kind: 'notDropped' })
		);
		expect(screen.queryByRole('alert')).toBeNull();
		warn.mockRestore();
	});

	it('drops the message of an earlier load when another file is dropped', async () => {
		const { container } = render(DeckWindow, { store: await connectedStore() });
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));
		hostSends([
			sequenced({
				kind: 'event',
				instance: 'deck',
				interface: DECK,
				event: 'loadFailed',
				payload: { reason: 'empty', file: 'empty.mp3' }
			})
		]);
		await tick();
		expect(screen.getByRole('alert')).toBeInTheDocument();

		drop(['/music/a.wav'], 40, 30);
		await tick();

		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('leaves a drop alone when its payload is not what the host sends', async () => {
		render(DeckWindow, { store: await connectedStore() });
		document.elementFromPoint = vi.fn(() => document.body);

		for (const payload of [
			null,
			{},
			{ paths: '/music/a.wav', x: 1, y: 1, shift: false },
			{ paths: [7], x: 1, y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: 'left', y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: 1, y: Number.NaN, shift: false },
			{ paths: ['/music/a.wav'], x: 1, y: 1 }
		]) {
			dropPayload(payload);
		}

		expect(document.elementFromPoint).not.toHaveBeenCalled();
		expect(commands.deckLoadFile).not.toHaveBeenCalled();
	});

	it('leaves a file dropped somewhere else alone', async () => {
		render(DeckWindow, { store: await connectedStore() });
		document.elementFromPoint = vi.fn(() => document.body);

		drop(['/music/a.wav'], 900, 30);

		expect(commands.deckLoadFile).not.toHaveBeenCalled();
	});
});
