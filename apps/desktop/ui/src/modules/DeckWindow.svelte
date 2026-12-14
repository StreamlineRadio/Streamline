<script lang="ts">
	import { DECK_INTERFACE, Deck, readDeckState, readLoadFailed } from '@streamline/module-deck';
	import { onMount } from 'svelte';
	import { commands } from '../lib/bindings';
	import DbMeter from '../lib/DbMeter.svelte';
	import { translate } from '../lib/messages';
	import type { HostStore } from '../lib/store.svelte';

	/** Inc 1 has one deck, which every deck window shows. */
	const DECK_INSTANCE = 'deck';
	/** The meter of the deck's player node, `DECK_NODE` in the app's `audio.rs`. */
	const DECK_METER = 'node-1';
	const FADE_OUT_MS = 3000;

	let { store }: { store: HostStore } = $props();

	let loadError = $state<string | null>(null);

	const deck = $derived(readDeckState(store.state(DECK_INSTANCE, DECK_INTERFACE)));
	const deckMeter = $derived(store.state(DECK_METER, 'streamline:meters@1'));

	const levels = (value: unknown): [number, number] =>
		Array.isArray(value) && value.length === 2 && value.every((level) => typeof level === 'number')
			? [value[0], value[1]]
			: [0, 0];

	const warnIfRefused = (command: Promise<unknown>) =>
		command.catch((err) => console.warn('the deck refused', err));

	onMount(() =>
		store.onEvent(DECK_INSTANCE, DECK_INTERFACE, 'loadFailed', (payload) => {
			const { reason, file } = readLoadFailed(payload);
			loadError = translate(`deck_load_failed_${reason}`, { file });
		})
	);

	/** A file the user drops on the deck window loads into the deck. */
	const loadDroppedFiles = (deckElement: HTMLElement) =>
		store.onEvent('host', 'streamline:file-drop@1', 'dropped', (payload) => {
			const { paths, x, y } = payload as { paths: string[]; x: number; y: number };
			const target = document.elementFromPoint(x, y);
			if (paths.length > 0 && target && deckElement.contains(target)) {
				warnIfRefused(commands.deckLoadFile(paths[0]));
			}
		});
</script>

<div class="h-full w-full" data-deck-window {@attach loadDroppedFiles}>
	<Deck
		{deck}
		{loadError}
		onplay={() => warnIfRefused(commands.deckPlay())}
		onpause={() => warnIfRefused(commands.deckPause())}
		onseek={(seconds) => warnIfRefused(commands.deckSeek(seconds))}
		onvolume={(volume) => warnIfRefused(commands.deckSetVolume(volume))}
		onfadeout={() => warnIfRefused(commands.deckFadeOut(FADE_OUT_MS))}
		ondismisserror={() => (loadError = null)}
	>
		{#snippet meter()}
			<DbMeter peak={levels(deckMeter?.peak)} rmsLevels={levels(deckMeter?.rms)} />
		{/snippet}
	</Deck>
</div>
