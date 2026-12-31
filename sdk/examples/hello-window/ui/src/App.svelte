<script lang="ts">
	import { faEject, faForward, faPause, faPlay } from '@fortawesome/free-solid-svg-icons';
	import {
		followState,
		IconButton,
		LevelMeter,
		Modal,
		NumberField,
		type DeckState,
		type HostApi
	} from '@streamline/components';
	import { onMount } from 'svelte';

	const DECK = 'streamline:deck@1';

	const { hostApi }: { hostApi: HostApi } = $props();
	const text: HostApi['text'] = (key, values) => hostApi.text(key, values);

	/** By the id of the deck, once Streamline has said which ones there are. */
	let decks = $state.raw<ReadonlyMap<string, Partial<DeckState>>>();
	/** The deck that the dialog is open for. */
	let jumpingDeckId = $state<string>();
	let seconds = $state(0);

	onMount(() => followState(hostApi, DECK, (states) => (decks = states)));

	/** Waits for a command, and says so when the deck refuses it. */
	async function send(command: Promise<unknown>) {
		try {
			await command;
		} catch (err) {
			console.error('the deck refuses a command', err);
			hostApi.showToast({ kind: 'error', text: text('refused') });
		}
	}

	/** The question is a dialog of Streamline, over the whole window. */
	async function eject(deckId: string, song: string) {
		const isSure = await hostApi.ask({
			title: text('eject'),
			text: text('ejectQuestion', { song }),
			confirm: text('eject'),
			cancel: text('cancel')
		});
		if (isSure) await hostApi.rpc(deckId, DECK, 'eject');
	}

	function jump() {
		if (jumpingDeckId) void send(hostApi.rpc(jumpingDeckId, DECK, 'seek', { seconds }));
		jumpingDeckId = undefined;
	}
</script>

{#if decks}
	<ul class="flex flex-col gap-2 p-3">
		{#each decks as [deckId, { currentSong, isPlaying }] (deckId)}
			<li class="flex gap-2">
				<!-- The meter is behind the page, so it can't be inside the box with a background. -->
				<div class="w-3 shrink-0">
					<LevelMeter {hostApi} instance={deckId} interface={DECK} label={text('level')} />
				</div>
				<div
					class="flex min-w-0 flex-1 items-center gap-2 rounded border border-primary-700 bg-primary-950 p-2"
				>
					<span class={['min-w-0 flex-1 truncate', !currentSong && 'text-primary-300']}>
						{currentSong?.title ?? text('empty')}
					</span>
					<IconButton
						icon={isPlaying ? faPause : faPlay}
						title={text(isPlaying ? 'pause' : 'play')}
						disabled={!currentSong}
						onclick={() => send(hostApi.rpc(deckId, DECK, isPlaying ? 'pause' : 'play'))}
					/>
					<IconButton
						icon={faForward}
						title={text('jump')}
						disabled={!currentSong}
						onclick={() => (jumpingDeckId = deckId)}
					/>
					<IconButton
						icon={faEject}
						title={text('eject')}
						disabled={!currentSong}
						onclick={() => send(eject(deckId, currentSong?.title ?? ''))}
					/>
				</div>
			</li>
		{:else}
			<li class="text-primary-300">{text('noDecks')}</li>
		{/each}
	</ul>
{/if}

{#if jumpingDeckId}
	<Modal title={text('jump')} width="16rem" onClose={() => (jumpingDeckId = undefined)}>
		<NumberField label={text('position')} unit="s" min={0} bind:value={seconds} />
		{#snippet actions()}
			<button
				type="button"
				class="rounded bg-secondary-700 px-4 py-1.5 text-primary-50 hover:bg-secondary-600"
				onclick={jump}
			>
				{text('go')}
			</button>
		{/snippet}
	</Modal>
{/if}
