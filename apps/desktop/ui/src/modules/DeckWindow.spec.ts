import type { ModuleToast } from '@streamline/components';
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { SongDrag } from '../lib/song-drag';
import { HostStore } from '../lib/store.svelte';
import DeckWindow from './DeckWindow.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		deckLoadFile: vi.fn(),
		deckLoadSong: vi.fn(),
		deckPlay: vi.fn(),
		deckPause: vi.fn(),
		deckStop: vi.fn(),
		deckEject: vi.fn(),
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
const METERS = 'streamline:meters@1';

const deckState = {
	currentSong: { id: null, title: 'Fixture', artist: null, album: null },
	duration: 3,
	isReady: true,
	isPlaying: false,
	isBuffering: false,
	volume: 1,
	acceptsFromQueue: false,
	lastStartedAt: null,
	loadId: 1,
	loadingFile: null,
	meter: 'node-3',
	position: 0
};

let seq = 0;
const sequenced = (message: Record<string, unknown>) =>
	({ epoch: 1, seq: ++seq, ...message }) as StoreMessage;

type Entry = { instance: string; interface: string; state: Record<string, unknown> };

async function connectedStore(
	entries: Entry[] = [{ instance: 'deck-a', interface: DECK, state: deckState }]
) {
	const store = new HostStore();
	await store.connect();
	seq = 0;
	hostSends([sequenced({ kind: 'snapshot', entries })]);
	return store;
}

function hostSends(messages: StoreMessage[]) {
	channels.at(-1)?.onmessage({ messages, live: [] });
}

function hostSendsPosition(position: number) {
	const live = [{ instance: 'deck-a', interface: DECK, field: 'position', value: position }];
	channels.at(-1)?.onmessage({ messages: [], live });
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

const loadFailed = (reason: string, file: string, instance = 'deck-a', byModule = false) =>
	sequenced({
		kind: 'event',
		instance,
		interface: DECK,
		event: 'loadFailed',
		payload: { reason, file, byModule }
	});

/** What the deck showed in its window, oldest first, each with the function that closes it. */
const shown: { toast: ModuleToast; close: Mock }[] = [];
const showToast = vi.fn((toast: ModuleToast) => {
	const close = vi.fn();
	shown.push({ toast, close });
	return close;
});

/** How often each message was closed. */
const closed = () => shown.map(({ close }) => close.mock.calls.length);

/** jsdom has no layout, so what lies at a point is said here, topmost first. */
function atThePoint(...elements: (Element | null)[]) {
	document.elementsFromPoint = vi.fn(() => elements.filter((element) => element !== null));
}

const onTheDeck = (container: HTMLElement) =>
	atThePoint(container.querySelector('[data-deck-window] div'));

const playingDeck = () =>
	connectedStore([
		{ instance: 'deck-a', interface: DECK, state: { ...deckState, isPlaying: true } }
	]);

describe('DeckWindow', () => {
	beforeEach(() => {
		channels.length = 0;
		shown.length = 0;
		showToast.mockClear();
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
	});

	it('shows the deck the host published', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		expect(screen.getByText('Fixture')).toBeInTheDocument();
		expect(screen.getByTestId('deck-duration')).toHaveTextContent('0:03.0');
	});

	it('says there is no engine when the host published none', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore([]), showToast });

		expect(screen.getByText("No audio engine, so the deck can't play")).toBeInTheDocument();
	});

	it('is an empty deck until the host has published it', async () => {
		const engine = { instance: 'audio-clock', interface: 'streamline:audio-clock@1', state: {} };
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore([engine]), showToast });
		expect(screen.getByText('Drop a song here')).toBeInTheDocument();

		hostSends([
			sequenced({ kind: 'patch', instance: 'deck-a', interface: DECK, changes: deckState })
		]);
		await tick();

		expect(screen.getByText('Fixture')).toBeInTheDocument();
	});

	it('keeps showing the song when the deck goes, as the window is there a little longer', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
		hostSendsPosition(1.2);
		await tick();

		hostSends([sequenced({ kind: 'removed', instance: 'deck-a', interface: DECK })]);
		await tick();

		expect(screen.getByText('Fixture')).toBeInTheDocument();
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:01.2');
		expect(screen.getByTestId('deck-duration')).toHaveTextContent('0:03.0');
	});

	it('says that this deck could not start when the host says so of its window', async () => {
		const store = await connectedStore([
			{ instance: 'deck-a', interface: DECK, state: { startFailed: true } }
		]);
		render(DeckWindow, { deckId: 'deck-a', store, showToast });

		expect(screen.getByText("This deck couldn't start, so it can't play")).toBeInTheDocument();
	});

	it('drives the deck through the host commands', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		await fireEvent.click(screen.getByRole('button', { name: 'Play' }));
		await fireEvent.change(screen.getByRole('slider', { name: 'Position in the song' }), {
			target: { value: '1.5' }
		});
		await fireEvent.input(screen.getByRole('slider', { name: 'Volume' }), {
			target: { value: '1' }
		});

		expect(commands.deckPlay).toHaveBeenCalledExactlyOnceWith('deck-a');
		expect(commands.deckSeek).toHaveBeenCalledExactlyOnceWith('deck-a', 1.5);
		expect(commands.deckSetVolume).toHaveBeenCalledExactlyOnceWith('deck-a', 10 ** (3 / 20));
	});

	it('stops and ejects the song of its own deck', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		await fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
		expect(commands.deckStop).toHaveBeenCalledExactlyOnceWith('deck-a');
		expect(commands.deckEject).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: 'Eject' }));
		expect(commands.deckEject).toHaveBeenCalledExactlyOnceWith('deck-a');
		expect(commands.deckStop).toHaveBeenCalledOnce();
	});

	it('seeks with the arrow keys only while its window is in focus', async () => {
		const { rerender } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore(),
			showToast,
			inFocus: false
		});

		await fireEvent.keyDown(document.body, { key: 'ArrowRight' });
		expect(commands.deckSeek).not.toHaveBeenCalled();

		await rerender({ inFocus: true });
		await fireEvent.keyDown(document.body, { key: 'ArrowRight', shiftKey: true });
		expect(commands.deckSeek).toHaveBeenCalledExactlyOnceWith('deck-a', 1);
	});

	it('shows the position of the deck again when the host refuses a seek', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.deckSeek.mockRejectedValue('refused');
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '1.5' } });

		await fireEvent.change(slider, { target: { value: '1.5' } });

		await vi.waitFor(() => expect(screen.getByTestId('deck-position')).toHaveTextContent('0:00.0'));
		expect(warn).toHaveBeenCalledWith('the deck refused', 'refused');
		warn.mockRestore();
	});

	it('keeps showing where a seek was asked when a load fails, which leaves the seek alone', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
		const slider = screen.getByRole('slider', { name: 'Position in the song' });
		await fireEvent.input(slider, { target: { value: '1.5' } });
		await fireEvent.change(slider, { target: { value: '1.5' } });
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:01.5');

		hostSends([loadFailed('empty', 'empty.mp3')]);
		await tick();

		expect(showToast).toHaveBeenCalledOnce();
		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:01.5');
	});

	it('pauses and fades out a playing song over 3 seconds', async () => {
		render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore([
				{ instance: 'deck-a', interface: DECK, state: { ...deckState, isPlaying: true } }
			]),
			showToast
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Fade out' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Pause' }));

		expect(commands.deckFadeOut).toHaveBeenCalledExactlyOnceWith('deck-a', 3000);
		expect(commands.deckPause).toHaveBeenCalledExactlyOnceWith('deck-a');
	});

	it('moves the position as the host plays the song', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		hostSendsPosition(1.2);
		await tick();

		expect(screen.getByTestId('deck-position')).toHaveTextContent('0:01.2');
	});

	it('shows the level of the meter its deck names', async () => {
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore([
				{ instance: 'deck-a', interface: DECK, state: deckState },
				{ instance: 'node-1', interface: METERS, state: { peak: [0, 0], rms: [0, 0] } },
				{ instance: 'node-3', interface: METERS, state: { peak: [1, 1], rms: [0.1, 0] } }
			]),
			showToast
		});

		const fill = container.querySelector('[data-channel="0"] .meter-fill') as HTMLElement;
		expect(fill.getAttribute('style')).toMatch(/inset\(33\.3\d*% /);
	});

	it.each([
		['missing', "Couldn't load a.mp3: the file is missing."],
		['unreadable', "Couldn't load a.mp3: the file can't be read."],
		['empty', "Couldn't load a.mp3: the file is empty."],
		['truncated', "Couldn't load a.mp3: the file is cut short."],
		['unsupported', "Couldn't load a.mp3: this isn't an audio format Streamline can play."],
		['unsupported_codec', "Couldn't load a.mp3: Streamline can't decode the audio in it."],
		['no_audio', "Couldn't load a.mp3: there is no audio in the file."],
		['corrupt', "Couldn't load a.mp3: the file is damaged."]
	])('shows a load that failed as %s as an error toast in its window', async (reason, text) => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		hostSends([loadFailed(reason, 'a.mp3')]);
		await tick();

		expect(showToast).toHaveBeenCalledExactlyOnceWith({ kind: 'error', text });
	});

	it('warns that a load is refused while too many reads hang, and leaves the file out of it', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		hostSends([loadFailed('busy', 'a.mp3')]);
		await tick();

		expect(showToast).toHaveBeenCalledExactlyOnceWith({
			kind: 'warning',
			text: "Too many files are still hanging, so the deck can't load another one yet. Check the drive or the network share."
		});
	});

	it('says nothing when it refuses a load of a module, as the user can still load', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		hostSends([loadFailed('busy', 'a.mp3', 'deck-a', true)]);
		await tick();
		expect(showToast).not.toHaveBeenCalled();

		hostSends([loadFailed('empty', 'a.mp3', 'deck-a', true)]);
		await tick();
		expect(showToast).toHaveBeenCalledOnce();
	});

	it('has no message line of its own, which would push the controls down', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		hostSends([loadFailed('empty', 'empty.mp3')]);
		await tick();

		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Dismiss' })).toBeNull();
	});

	it('adds a message for every failed load, also with the same text, and closes none', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

		hostSends([loadFailed('empty', 'broken.mp3')]);
		hostSends([loadFailed('empty', 'broken.mp3')]);
		await tick();

		const broken = { kind: 'error', text: "Couldn't load broken.mp3: the file is empty." };
		expect(shown.map(({ toast }) => toast)).toEqual([broken, broken]);
		expect(closed()).toEqual([0, 0]);
	});

	describe('the messages of failed loads', () => {
		const patch = (changes: Record<string, unknown>) =>
			sequenced({ kind: 'patch', instance: 'deck-a', interface: DECK, changes });
		const songNamed = (title: string) => ({ id: title, title, artist: null, album: null });
		/** What the host sends when a load has put its song in. */
		const loaded = (loadId: number, title: string) =>
			patch({ loadId, currentSong: songNamed(title) });

		it('all close once a load puts a song in, each only once', async () => {
			render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
			hostSends([loadFailed('missing', 'gone.mp3')]);
			hostSends([loadFailed('empty', 'broken.mp3')]);
			await tick();
			expect(closed()).toEqual([0, 0]);

			hostSends([loaded(2, 'From the library')]);
			await tick();
			expect(closed()).toEqual([1, 1]);

			hostSends([loaded(3, 'The next one')]);
			await tick();
			expect(closed()).toEqual([1, 1]);
		});

		// The host leaves out a `currentSong` that reads the same as the one it sent before.
		it('all close for the same file again, or another one with the same title and tags', async () => {
			render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
			hostSends([loadFailed('missing', 'gone.mp3')]);
			hostSends([loadFailed('empty', 'broken.mp3')]);
			await tick();

			hostSends([patch({ loadId: 2 })]);
			await tick();

			expect(closed()).toEqual([1, 1]);
		});

		it('stay when the song that was in the deck ends, and close with the next one', async () => {
			render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

			hostSends([loadFailed('missing', 'gone.mp3'), patch({ loadId: null, currentSong: null })]);
			await tick();
			hostSends([loadFailed('empty', 'broken.mp3')]);
			await tick();
			expect(closed()).toEqual([0, 0]);

			hostSends([loaded(2, 'The next one')]);
			await tick();
			expect(closed()).toEqual([1, 1]);
		});

		it('stay while no load succeeds, whatever else changes on the deck', async () => {
			render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
			hostSends([loadFailed('missing', 'gone.mp3')]);
			await tick();

			hostSends([patch({ isPlaying: true, volume: 0.5 }), loadFailed('empty', 'broken.mp3')]);
			hostSendsPosition(1.2);
			await tick();

			expect(closed()).toEqual([0, 0]);
		});

		it('shows when an earlier load put its song in right before it', async () => {
			render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });

			hostSends([loaded(2, 'Earlier'), loadFailed('missing', 'gone.mp3')]);
			await tick();

			expect(shown[0].toast.text).toMatch(/gone\.mp3/);
			expect(closed()).toEqual([0]);
		});

		it('keeps the one that came after the new song, and closes the ones from before it', async () => {
			render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
			hostSends([loadFailed('missing', 'before.mp3')]);
			await tick();

			hostSends([loaded(2, 'Another'), loadFailed('missing', 'after.mp3')]);
			await tick();

			expect(closed()).toEqual([1, 0]);
		});

		it('stay when another deck puts a song in', async () => {
			const store = await connectedStore([
				{ instance: 'deck-a', interface: DECK, state: deckState },
				{ instance: 'deck-b', interface: DECK, state: deckState }
			]);
			render(DeckWindow, { deckId: 'deck-a', store, showToast });
			hostSends([loadFailed('empty', 'broken.mp3')]);
			await tick();

			hostSends([
				sequenced({
					kind: 'patch',
					instance: 'deck-b',
					interface: DECK,
					changes: { loadId: 2, currentSong: songNamed('On B') }
				})
			]);
			await tick();

			expect(closed()).toEqual([0]);
		});
	});

	it('loads the first file dropped on it', async () => {
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore(),
			showToast
		});
		onTheDeck(container);

		drop(['/music/a.wav', '/music/b.wav'], 40, 30);

		expect(document.elementsFromPoint).toHaveBeenCalledWith(40, 30);
		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('deck-a', '/music/a.wav', false);
	});

	it('loads a file dropped on its toast, as on the deck below it', async () => {
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore(),
			showToast
		});
		const toastLayer = document.createElement('div');
		toastLayer.dataset.moduleToasts = '';
		toastLayer.innerHTML = '<div role="alert"><span>Couldn&apos;t load</span></div>';
		container.append(toastLayer);
		atThePoint(
			toastLayer.querySelector('span'),
			toastLayer.querySelector('[role="alert"]'),
			container.querySelector('[data-deck-window] div')
		);

		drop(['/music/a.wav'], 40, 12);

		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('deck-a', '/music/a.wav', false);
	});

	it('replaces the song when a file is dropped with Shift held', async () => {
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await playingDeck(),
			showToast
		});
		onTheDeck(container);

		drop(['/music/a.wav'], 40, 30, true);

		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('deck-a', '/music/a.wav', true);
		expect(showToast).not.toHaveBeenCalled();
	});

	it('asks a paused deck to play a file dropped with Shift held at once', async () => {
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore(),
			showToast
		});
		onTheDeck(container);

		drop(['/music/a.wav'], 40, 30, true);

		expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith('deck-a', '/music/a.wav', true);
	});

	it('keeps the song and says in its window why a replacement failed to load', async () => {
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await playingDeck(),
			showToast
		});
		onTheDeck(container);

		drop(['/music/empty.mp3'], 40, 30, true);
		hostSends([loadFailed('empty', 'empty.mp3')]);
		await tick();

		expect(showToast).toHaveBeenCalledExactlyOnceWith({
			kind: 'error',
			text: "Couldn't load empty.mp3: the file is empty."
		});
		expect(screen.getByText('Fixture')).toBeInTheDocument();
		expect(screen.getByRole('button', { name: 'Pause' })).toBeEnabled();
	});

	it('warns in its window why a file dropped on a playing deck did not load', async () => {
		commands.deckLoadFile.mockRejectedValue({ kind: 'playing' });
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await playingDeck(),
			showToast
		});
		onTheDeck(container);

		drop(['/music/a.wav'], 40, 30);

		await vi.waitFor(() =>
			expect(showToast).toHaveBeenCalledExactlyOnceWith({
				kind: 'warning',
				text: "The deck is playing, so it won't load another song. Pause the song or fade it out first, or hold Shift while you drop a song to replace it."
			})
		);
		expect(screen.getByText('Fixture')).toBeInTheDocument();
	});

	it('warns in the console, not in its window, when the host refuses a drop for another reason', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		commands.deckLoadFile.mockRejectedValue({ kind: 'notDropped' });
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore(),
			showToast
		});
		onTheDeck(container);

		drop(['/music/a.wav'], 40, 30);

		await vi.waitFor(() =>
			expect(warn).toHaveBeenCalledWith('the deck refused', { kind: 'notDropped' })
		);
		expect(showToast).not.toHaveBeenCalled();
		warn.mockRestore();
	});

	it('keeps the message of an earlier load when another file is dropped', async () => {
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await connectedStore(),
			showToast
		});
		onTheDeck(container);
		hostSends([loadFailed('empty', 'empty.mp3')]);
		await tick();

		drop(['/music/a.wav'], 40, 30);

		expect(commands.deckLoadFile).toHaveBeenCalledOnce();
		expect(closed()).toEqual([0]);
	});

	it('adds a warning for every drop a playing deck refuses, and keeps them all', async () => {
		commands.deckLoadFile.mockRejectedValue({ kind: 'playing' });
		const { container } = render(DeckWindow, {
			deckId: 'deck-a',
			store: await playingDeck(),
			showToast
		});
		onTheDeck(container);

		drop(['/music/a.wav'], 40, 30);
		drop(['/music/a.wav'], 40, 30);

		await vi.waitFor(() => expect(showToast).toHaveBeenCalledTimes(2));
		expect(shown.map(({ toast }) => toast.kind)).toEqual(['warning', 'warning']);
		expect(closed()).toEqual([0, 0]);
	});

	it('leaves a drop alone when its payload is not what the host sends', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
		atThePoint(document.body);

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

		expect(document.elementsFromPoint).not.toHaveBeenCalled();
		expect(commands.deckLoadFile).not.toHaveBeenCalled();
	});

	describe('two deck windows', () => {
		const otherDeck = {
			...deckState,
			currentSong: { id: null, title: 'Other', artist: null, album: null },
			loadId: 7,
			meter: 'node-4'
		};

		/** Deck A and deck B, each in a window of its own with its own toasts. */
		async function twoWindows(deckB: Record<string, unknown> = otherDeck) {
			const store = await connectedStore([
				{ instance: 'deck-a', interface: DECK, state: deckState },
				{ instance: 'deck-b', interface: DECK, state: deckB },
				{ instance: 'node-3', interface: METERS, state: { peak: [0, 0], rms: [0, 0] } },
				{ instance: 'node-4', interface: METERS, state: { peak: [1, 1], rms: [0.1, 0] } }
			]);
			const toastsOfB = vi.fn(() => vi.fn());
			const windowA = render(DeckWindow, { deckId: 'deck-a', store, showToast }).container;
			const windowB = render(DeckWindow, {
				deckId: 'deck-b',
				store,
				showToast: toastsOfB
			}).container;
			return { windowA, windowB, toastsOfB };
		}

		const meterTop = (container: HTMLElement) =>
			(container.querySelector('[data-channel="0"] .meter-fill') as HTMLElement).getAttribute(
				'style'
			);

		it('each show the song and the meter of their own deck', async () => {
			const { windowA, windowB } = await twoWindows();

			expect(within(windowA).getByText('Fixture')).toBeInTheDocument();
			expect(within(windowA).queryByText('Other')).toBeNull();
			expect(within(windowB).getByText('Other')).toBeInTheDocument();
			expect(meterTop(windowA)).toMatch(/inset\(100% /);
			expect(meterTop(windowB)).toMatch(/inset\(33\.3\d*% /);
		});

		it('each show the message of their own deck', async () => {
			const { toastsOfB } = await twoWindows();

			hostSends([loadFailed('empty', 'broken.mp3', 'deck-b')]);
			await tick();

			expect(showToast).not.toHaveBeenCalled();
			expect(toastsOfB).toHaveBeenCalledExactlyOnceWith({
				kind: 'error',
				text: "Couldn't load broken.mp3: the file is empty."
			});
		});

		it('each show the file their own deck loads', async () => {
			const { windowA, windowB } = await twoWindows({ ...otherDeck, loadingFile: 'next.wav' });

			await vi.waitFor(() =>
				expect(within(windowB).getByTestId('deck-loading-next')).toHaveTextContent(
					'Loading next: next.wav'
				)
			);
			expect(within(windowA).getByTestId('deck-loading-next')).toHaveTextContent(/^\s*$/);
		});

		it('each drive their own deck', async () => {
			const { windowB } = await twoWindows();

			await fireEvent.click(within(windowB).getByRole('button', { name: 'Play' }));

			expect(commands.deckPlay).toHaveBeenCalledExactlyOnceWith('deck-b');
		});

		it('load a file into the deck of the window it was dropped on only', async () => {
			const { windowB } = await twoWindows();
			onTheDeck(windowB);

			drop(['/music/a.wav'], 40, 30);

			expect(commands.deckLoadFile).toHaveBeenCalledExactlyOnceWith(
				'deck-b',
				'/music/a.wav',
				false
			);
		});
	});

	describe('songs that are dragged onto it', () => {
		const at = { x: 40, y: 30, shift: false, copy: false };
		const mark = () => document.querySelector('[data-takes-songs]');

		async function dragOver(store: HostStore, ...songIds: string[]) {
			const { container } = render(DeckWindow, { deckId: 'deck-a', store, showToast });
			await tick();
			onTheDeck(container);
			return new SongDrag(async () => songIds);
		}

		it('load the first one, by the rules of a file', async () => {
			const drag = await dragOver(await connectedStore(), 'song-1', 'song-2');

			await drag.drop(at);
			await drag.drop({ ...at, shift: true });

			expect(commands.deckLoadSong.mock.calls).toEqual([
				['deck-a', 'song-1', false],
				['deck-a', 'song-1', true]
			]);
			expect(showToast).not.toHaveBeenCalled();
		});

		it('show that the deck takes them, until they are gone', async () => {
			const drag = await dragOver(await connectedStore(), 'song-1');
			expect(mark()).toBeNull();

			drag.move(at);
			await tick();
			expect(mark()).not.toBeNull();

			drag.cancel();
			await tick();
			expect(mark()).toBeNull();
		});

		it('show on a playing deck only with Shift that it takes them', async () => {
			const drag = await dragOver(await playingDeck(), 'song-1');

			drag.move(at);
			await tick();
			expect(mark()).toBeNull();

			drag.move({ ...at, shift: true });
			await tick();
			expect(mark()).not.toBeNull();
		});

		it('get the same warning as a file when a playing deck refuses them', async () => {
			commands.deckLoadSong.mockRejectedValue({ kind: 'playing' });
			const drag = await dragOver(await playingDeck(), 'song-1');

			await drag.drop(at);

			await vi.waitFor(() =>
				expect(shown.map(({ toast }) => toast)).toEqual([
					{ kind: 'warning', text: expect.stringContaining('The deck is playing') }
				])
			);
		});

		it('say so when the library no longer has the song', async () => {
			commands.deckLoadSong.mockRejectedValue({ kind: 'unknownSong' });
			const drag = await dragOver(await connectedStore(), 'song-1');

			await drag.drop(at);

			await vi.waitFor(() =>
				expect(shown.map(({ toast }) => toast)).toEqual([
					{ kind: 'error', text: expect.stringContaining('no longer in the library') }
				])
			);
		});

		it('do nothing on a window whose deck could not start', async () => {
			const state = { ...deckState, startFailed: true };
			const drag = await dragOver(
				await connectedStore([{ instance: 'deck-a', interface: DECK, state }]),
				'song-1'
			);

			drag.move(at);
			await tick();

			expect(mark()).toBeNull();
		});
	});

	it('leaves a file dropped somewhere else alone', async () => {
		render(DeckWindow, { deckId: 'deck-a', store: await connectedStore(), showToast });
		atThePoint(document.body);

		drop(['/music/a.wav'], 900, 30);

		expect(commands.deckLoadFile).not.toHaveBeenCalled();
	});
});
