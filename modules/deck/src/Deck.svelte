<script lang="ts">
	import type { Snippet } from 'svelte';
	import { faArrowTrendDown, faPause, faPlay, faXmark } from '@fortawesome/free-solid-svg-icons';
	import { IconButton } from '@streamline/components';
	import { m } from './paraglide/messages.js';
	import { formatTime } from './time';
	import type { DeckState } from './deck-state';

	interface Props {
		/** `undefined` while the app has no audio engine. */
		deck: DeckState | undefined;
		/** Why the last load failed, until it is dismissed. */
		loadError?: string | null;
		/** The level meter of the deck. */
		meter?: Snippet;
		onplay: () => void;
		onpause: () => void;
		onseek: (seconds: number) => void;
		onvolume: (volume: number) => void;
		onfadeout: () => void;
		ondismisserror?: () => void;
	}

	const {
		deck,
		loadError = null,
		meter,
		onplay,
		onpause,
		onseek,
		onvolume,
		onfadeout,
		ondismisserror
	}: Props = $props();

	/** Where a drag of the position slider is, until it is let go. */
	let seekPreview = $state<number | null>(null);
	let volumeTrackHeight = $state(0);

	const song = $derived(deck?.song ?? null);
	const position = $derived(seekPreview ?? deck?.position ?? 0);
	const duration = $derived(deck?.duration ?? 0);
	const remaining = $derived(Math.max(0, duration - position));
	const isPlaying = $derived(deck?.isPlaying === true);
	const remainingClass = $derived(
		isPlaying && remaining > 0 && remaining < 10
			? 'text-danger-400'
			: isPlaying && remaining >= 10 && remaining < 30
				? 'text-secondary-400'
				: 'text-primary-200'
	);

	const sliderValue = (event: Event) => Number((event.currentTarget as HTMLInputElement).value);

	function seek(seconds: number) {
		seekPreview = null;
		onseek(seconds);
	}
</script>

{#if deck === undefined}
	<div
		class="flex h-full w-full items-center justify-center bg-primary-950 p-3 text-center text-sm text-primary-300"
	>
		{m.deck_no_engine()}
	</div>
{:else}
	<div
		class="relative flex h-full min-h-0 w-full min-w-0 overflow-hidden bg-primary-950 text-primary-100 select-none"
	>
		<div
			class={[
				'absolute inset-x-0 top-0 h-0.5 origin-left bg-secondary-500 transition-transform duration-300',
				isPlaying ? 'scale-x-100' : 'scale-x-0'
			]}
		></div>

		<div class="flex min-w-0 flex-1 flex-col gap-1.5 p-2">
			<div class="flex min-w-0 items-start gap-2">
				<div class="min-w-0 flex-1">
					<div class="truncate text-sm leading-snug font-semibold">
						{song?.title ?? m.deck_empty()}
					</div>
					<div class="truncate text-xs leading-snug text-primary-300">
						{song?.artist ?? ' '}
					</div>
				</div>
				{#if song && deck.isBuffering}
					<span class="shrink-0 text-xs text-warning-400">{m.deck_buffering()}</span>
				{/if}
			</div>

			{#if loadError}
				<div
					role="alert"
					class="flex items-center gap-2 rounded border border-danger-800 bg-danger-950 px-2 py-1 text-xs text-danger-200"
				>
					<span class="min-w-0 flex-1">{loadError}</span>
					<IconButton
						icon={faXmark}
						title={m.deck_dismiss_error()}
						size="xs"
						onclick={ondismisserror}
					/>
				</div>
			{/if}

			<div class="flex items-center gap-1">
				<IconButton
					icon={isPlaying ? faPause : faPlay}
					title={isPlaying ? m.deck_pause() : m.deck_play()}
					size="sm"
					disabled={song === null}
					active={isPlaying}
					activeVariant="success"
					onclick={isPlaying ? onpause : onplay}
				/>
				<IconButton
					icon={faArrowTrendDown}
					title={m.deck_fade_out()}
					size="sm"
					disabled={song === null || !isPlaying}
					onclick={onfadeout}
				/>
			</div>

			<div
				class="grid grid-cols-3 divide-x divide-primary-800 rounded border border-primary-800 bg-primary-900"
			>
				{@render time(m.deck_position(), formatTime(position), 'deck-position', 'text-primary-200')}
				{@render time(m.deck_duration(), formatTime(duration), 'deck-duration', 'text-primary-200')}
				{@render time(
					m.deck_remaining(),
					`-${formatTime(remaining)}`,
					'deck-remaining',
					remainingClass
				)}
			</div>

			<input
				type="range"
				min="0"
				max={duration}
				step="0.1"
				value={position}
				disabled={song === null || duration === 0}
				aria-label={m.deck_seek()}
				class="w-full accent-secondary-500 disabled:opacity-40"
				oninput={(event) => (seekPreview = sliderValue(event))}
				onchange={(event) => seek(sliderValue(event))}
			/>
		</div>

		<div class="flex gap-1.5 py-2 pr-2">
			<div class="flex w-5 flex-col items-center gap-1">
				<span class="side-label">{m.deck_volume_short()}</span>
				<div class="min-h-0 flex-1" bind:clientHeight={volumeTrackHeight}>
					<input
						type="range"
						min="0"
						max="1"
						step="0.01"
						value={deck.volume}
						aria-label={m.deck_volume()}
						class="block w-5 cursor-pointer accent-secondary-500 [direction:rtl] [writing-mode:vertical-lr]"
						style:height="{volumeTrackHeight}px"
						oninput={(event) => onvolume(sliderValue(event))}
					/>
				</div>
			</div>
			{#if meter}
				<div class="flex w-3 flex-col gap-1">
					<span class="side-label">{m.deck_level_short()}</span>
					<div class="min-h-0 flex-1">
						{@render meter()}
					</div>
				</div>
			{/if}
		</div>
	</div>
{/if}

{#snippet time(label: string, value: string, testId: string, valueClass: string)}
	<div class="flex min-w-0 flex-col items-center px-1 py-1">
		<span class="text-[0.55rem] leading-none tracking-widest text-primary-400 uppercase">
			{label}
		</span>
		<span data-testid={testId} class={['font-mono text-xs leading-tight tabular-nums', valueClass]}>
			{value}
		</span>
	</div>
{/snippet}

<style>
	.side-label {
		font-size: 0.5rem;
		line-height: 1;
		letter-spacing: 0.1em;
		text-transform: uppercase;
		color: var(--color-primary-400);
	}
</style>
