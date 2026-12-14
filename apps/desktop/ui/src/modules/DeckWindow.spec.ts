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

function drop(paths: string[], x: number, y: number) {
	hostSends([
		sequenced({
			kind: 'event',
			instance: 'host',
			interface: 'streamline:file-drop@1',
			event: 'dropped',
			payload: { paths, x, y }
		})
	]);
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
			target: { value: '0.5' }
		});

		expect(commands.deckPlay).toHaveBeenCalledOnce();
		expect(commands.deckSeek).toHaveBeenCalledExactlyOnceWith(1.5);
		expect(commands.deckSetVolume).toHaveBeenCalledExactlyOnceWith(0.5);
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

	it('loads the first file dropped on it', async () => {
		const { container } = render(DeckWindow, { store: await connectedStore() });
		document.elementFromPoint = vi.fn(() => container.querySelector('[data-deck-window] div'));

		drop(['/music/a.wav', '/music/b.wav'], 40, 30);

		expect(document.elementFromPoint).toHaveBeenCalledWith(40, 30);
		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('/music/a.wav');
	});

	it('leaves a file dropped somewhere else alone', async () => {
		render(DeckWindow, { store: await connectedStore() });
		document.elementFromPoint = vi.fn(() => document.body);

		drop(['/music/a.wav'], 900, 30);

		expect(commands.deckLoadFile).not.toHaveBeenCalled();
	});
});
