<script lang="ts">
	import { elementUnderToasts, type ModuleToast, type ShowToast } from '@streamline/components';
	import { DECK_INTERFACE, Deck, readDeckState, readLoadFailed } from '@streamline/module-deck';
	import { onMount } from 'svelte';
	import { commands } from '../lib/bindings';
	import DbMeter from '../lib/DbMeter.svelte';
	import { FILE_DROP_INTERFACE, readDropped } from '../lib/file-drop';
	import { translate } from '../lib/messages';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';

	/** Inc 1 has one deck, which every deck window shows. */
	const DECK_INSTANCE = 'deck';
	/** The meter of the first player the app gives its audio engine, which is the deck. */
	const DECK_METER = 'node-1';
	const FADE_OUT_MS = 3000;

	let {
		store,
		showToast,
		inFocus = true
	}: { store: HostStore; showToast: ShowToast; inFocus?: boolean } = $props();

	/** What the deck said in its window, each with the load that was in the deck when it came up. */
	let messages: { close: () => void; loadId: number | null }[] = [];

	const readDeck = () => readDeckState(store.state(DECK_INSTANCE, DECK_INTERFACE));
	const deck = $derived(readDeck());
	const deckMeter = $derived(store.state(DECK_METER, 'streamline:meters@1'));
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
		commands.deckSeek(seconds).catch((err) => {
			console.warn('the deck refused', err);
			throw err;
		});

	function showMessage(toast: ModuleToast) {
		// Read anew: `deck` only follows once the store has taken in all of its messages.
		messages.push({ close: showToast(toast), loadId: readDeck()?.loadId ?? null });
	}

	onMount(() =>
		store.onEvent(DECK_INSTANCE, DECK_INTERFACE, 'loadFailed', (payload) => {
			const { reason, file } = readLoadFailed(payload);
			// The deck didn't try the file: nothing is wrong with it.
			const kind = reason === 'busy' ? 'warning' : 'error';
			showMessage({ kind, text: translate(`deck_load_failed_${reason}`, { file }) });
		})
	);

	const isPlayingRefusal = (err: unknown) =>
		typeof err === 'object' && err !== null && 'kind' in err && err.kind === 'playing';

	function loadDroppedFile(path: string, playNow: boolean) {
		commands.deckLoadFile(path, playNow).catch((err) => {
			if (isPlayingRefusal(err)) {
				showMessage({ kind: 'warning', text: m.deck_load_refused_playing() });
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
				loadDroppedFile(dropped.paths[0], dropped.shift);
			}
		});
</script>

<div class="h-full w-full" data-deck-window {@attach loadDroppedFiles}>
	<Deck
		{deck}
		fadeOutMs={FADE_OUT_MS}
		{inFocus}
		onplay={() => warnIfRefused(commands.deckPlay())}
		onpause={() => warnIfRefused(commands.deckPause())}
		onseek={seek}
		onvolume={(volume) => warnIfRefused(commands.deckSetVolume(volume))}
		onfadeout={() => warnIfRefused(commands.deckFadeOut(FADE_OUT_MS))}
	>
		{#snippet meter()}
			<DbMeter peak={levels(deckMeter?.peak)} rmsLevels={levels(deckMeter?.rms)} />
		{/snippet}
	</Deck>
</div>
