<script module lang="ts">
	/** The module id of a Deck window in a layout. */
	export const DECK_MODULE_ID = 'streamline.deck';
</script>

<script lang="ts">
	import type { ModuleToast, ShowToast } from '@streamline/components';
	import { elementUnderToasts } from '@streamline/components/internal';
	import { DECK_INTERFACE, Deck, readDeckState, readLoadFailed } from '@streamline/module-deck';
	import { onMount } from 'svelte';
	import { hasAudioEngine } from '../lib/audio-clock';
	import { commands, type DeckError } from '../lib/bindings';
	import DbMeter from '../lib/DbMeter.svelte';
	import { FILE_DROP_INTERFACE, readDropped } from '../lib/file-drop';
	import { translate } from '../lib/messages';
	import { addSongTarget, type DragPoint } from '../lib/song-drag';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';

	const FADE_OUT_MS = 3000;

	/** `deckId` is the id of the window, which is the instance of its deck in the store. */
	let {
		deckId,
		store,
		showToast,
		inFocus = true
	}: { deckId: string; store: HostStore; showToast: ShowToast; inFocus?: boolean } = $props();

	/** What the deck said in its window, each with the load that was in the deck when it came up. */
	let messages: { close: () => void; loadId: number | null }[] = [];

	const readState = () => store.state(deckId, DECK_INTERFACE);
	let lastState: ReturnType<typeof readState>;
	/**
	 * The deck goes before its window does when another layout takes over, with its song or without it.
	 * The window then shows what it had, and not an empty deck in between.
	 */
	const deckState = $derived.by(() => (lastState = readState() ?? lastState));
	const deck = $derived(readDeckState(deckState));
	const meterInstance = $derived(deckState?.meter);
	const deckMeter = $derived(
		typeof meterInstance === 'string'
			? store.state(meterInstance, 'streamline:meters@1')
			: undefined
	);
	const loadId = $derived(deck?.loadId ?? null);

	// A message is about an earlier load once a later one has put its song in. The song alone can't
	// tell: the same file, or another one with the same title and tags, reads the same.
	$effect(() => {
		if (loadId === null) return;
		for (const message of messages) {
			if (message.loadId !== loadId) message.close();
		}
		messages = messages.filter((message) => message.loadId === loadId);
	});

	const levels = (value: unknown): [number, number] =>
		Array.isArray(value) && value.length === 2 && value.every((level) => typeof level === 'number')
			? [value[0], value[1]]
			: [0, 0];

	const warnIfRefused = (command: Promise<unknown>) =>
		command.catch((err) => console.warn('the deck refused', err));

	/** Rejects when the host refuses, so the deck stops showing where the seek was to go. */
	const seek = (seconds: number) =>
		commands.deckSeek(deckId, seconds).catch((err) => {
			console.warn('the deck refused', err);
			throw err;
		});

	function showMessage(toast: ModuleToast) {
		// Read anew: `deck` only follows once the store has taken in all of its messages.
		messages.push({ close: showToast(toast), loadId: readDeckState(readState())?.loadId ?? null });
	}

	onMount(() =>
		store.onEvent(deckId, DECK_INTERFACE, 'loadFailed', (payload) => {
			const { reason, file, byModule } = readLoadFailed(payload);
			// The deck refuses modules sooner than the user, who can still load.
			if (reason === 'busy' && byModule) return;
			// The deck didn't try the file: nothing is wrong with it.
			const kind = reason === 'busy' ? 'warning' : 'error';
			showMessage({ kind, text: translate(`deck_load_failed_${reason}`, { file }) });
		})
	);

	const isRefusal = (err: unknown, kind: DeckError['kind']) =>
		typeof err === 'object' && err !== null && 'kind' in err && err.kind === kind;

	/** Where songs are dragged over the deck now. */
	let songsOver = $state.raw<DragPoint | null>(null);
	/** The same as what the host refuses, so no drop comes as a surprise. */
	const takesSongs = $derived(
		songsOver !== null && deck && !deck.startFailed && (!deck.isPlaying || songsOver.shift)
	);

	function tellIfRefused(load: Promise<unknown>) {
		load.catch((err) => {
			if (isRefusal(err, 'playing')) {
				showMessage({ kind: 'warning', text: m.deck_load_refused_playing() });
			} else if (isRefusal(err, 'unknownSong')) {
				showMessage({ kind: 'error', text: m.deck_load_refused_unknown_song() });
			} else {
				console.warn('the deck refused', err);
			}
		});
	}

	/** A file the user drops on the deck window loads into the deck, and with Shift held plays at once. */
	const loadDroppedFiles = (deckElement: HTMLElement) =>
		store.onEvent('host', FILE_DROP_INTERFACE, 'dropped', (payload) => {
			const dropped = readDropped(payload);
			if (!dropped || dropped.paths.length === 0) return;
			const target = elementUnderToasts(dropped.x, dropped.y);
			if (target && deckElement.contains(target)) {
				tellIfRefused(commands.deckLoadFile(deckId, dropped.paths[0], dropped.shift));
			}
		});

	/** Dragged songs do what files do: the first one loads, and with Shift held plays at once. */
	const loadDraggedSongs = (deckElement: HTMLElement) =>
		addSongTarget({
			element: deckElement,
			hover: (over) => (songsOver = over),
			drop: ([songId], { shift }) => tellIfRefused(commands.deckLoadSong(deckId, songId, shift))
		});
</script>

<div
	class="relative h-full w-full"
	data-deck-window
	{@attach loadDroppedFiles}
	{@attach loadDraggedSongs}
>
	<Deck
		{deck}
		hasEngine={hasAudioEngine(store)}
		fadeOutMs={FADE_OUT_MS}
		{inFocus}
		onplay={() => warnIfRefused(commands.deckPlay(deckId))}
		onpause={() => warnIfRefused(commands.deckPause(deckId))}
		onstop={() => warnIfRefused(commands.deckStop(deckId))}
		oneject={() => warnIfRefused(commands.deckEject(deckId))}
		onseek={seek}
		onvolume={(volume) => warnIfRefused(commands.deckSetVolume(deckId, volume))}
		onfadeout={() => warnIfRefused(commands.deckFadeOut(deckId, FADE_OUT_MS))}
	>
		{#snippet meter()}
			<DbMeter peak={levels(deckMeter?.peak)} rmsLevels={levels(deckMeter?.rms)} />
		{/snippet}
	</Deck>
	{#if takesSongs}
		<div
			class="pointer-events-none absolute inset-0 border-2 border-secondary-500 bg-secondary-500/15"
			data-takes-songs
		></div>
	{/if}
</div>
