<script lang="ts">
	import type { Snippet } from 'svelte';
	import {
		faArrowTrendDown,
		faEject,
		faPause,
		faPlay,
		faRotateLeft,
		faStop
	} from '@fortawesome/free-solid-svg-icons';
	import { IconButton } from '@streamline/components';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import { gainToDecibels, gainToPosition, positionToGain } from './fader';
	import { formatTime } from './time';
	import type { DeckState } from './deck-state';

	interface Props {
		/** `undefined` while the app has no audio engine. */
		deck: DeckState | undefined;
		/** How long the fade-out lasts, which `onfadeout` asks the host for. */
		fadeOutMs: number;
		/** The level meter of the deck. */
		meter?: Snippet;
		onplay: () => void;
		onpause: () => void;
		/** Stops the song and goes back to its start. */
		onstop: () => void;
		/** Empties the deck, and cancels the loads on their way. */
		oneject: () => void;
		/** A promise that rejects tells the deck the seek failed. */
		onseek: (seconds: number) => void | Promise<unknown>;
		onvolume: (volume: number) => void;
		onfadeout: () => void;
		/**
		 * The user works in the window of the deck, also in its title bar. The arrow keys then seek
		 * wherever the focus is, so a host with more windows has to say this.
		 */
		inFocus?: boolean;
	}

	const {
		deck,
		fadeOutMs,
		meter,
		onplay,
		onpause,
		onstop,
		oneject,
		onseek,
		onvolume,
		onfadeout,
		inFocus = true
	}: Props = $props();

	/** How close the deck has to come to where a seek was asked for, in seconds, to have landed. */
	const SEEK_LANDED_WITHIN = 0.25;
	/**
	 * How long a seek may take while a load runs, in seconds. The deck is not ready during a load,
	 * also once its seeks have landed, so a deck that plays on for longer has landed them.
	 */
	const SEEK_DURING_LOAD_TAKES = 0.5;
	/** How long the deck shows where a seek was asked to go, once no seek or load runs any more. */
	const SEEK_SHOWN_AFTER_READY_MS = 500;
	const FADE_TICK_MS = 50;
	/** How long after the end of a fade the deck may keep playing before it is shown playing on. */
	const FADE_GRACE_MS = 1000;
	/** How far ArrowLeft and ArrowRight seek the song, in seconds: with Shift, with Ctrl, and without. */
	const KEY_SEEK_FINE_SECONDS = 1;
	const KEY_SEEK_COARSE_SECONDS = 30;
	const KEY_SEEK_SECONDS = 5;
	/** How long a load runs before the deck shows it, so a quick one doesn't flicker. */
	const LOADING_SHOWN_AFTER_MS = 500;
	/** The width the buttons and the position slider need to be next to each other, in px. */
	const CONTROLS_WIDTH = 160;

	/** Where the position slider is dragged to, until it is let go. */
	let dragPosition = $state<number | null>(null);
	/** Where the host was last asked to seek to, until the deck has gone there. */
	let askedPosition = $state<number | null>(null);
	/**
	 * Whether an earlier seek was on its way when the host was asked to seek to where the deck still
	 * was. The deck goes to the earlier one first, so it has to leave before the last one can land.
	 */
	let leavesFirst = false;
	/** When the deck was last where a seek that leaves first was asked to go, as `Date.now()`. */
	let lastThereAt = 0;
	/** The `loadId` of the song the seek was asked in: a load that takes its place drops the seek. */
	let seekLoadId: number | null = null;
	let root = $state<HTMLElement>();
	let volumeTrackHeight = $state(0);
	let controlsWidth = $state(0);
	/** When the fade-out that was asked for ends, as `Date.now()`. `null` while none runs. */
	let fadeEndsAt = $state<number | null>(null);
	/**
	 * The `startedAt` of the song that fades out. `undefined` for a paused one until it plays: the
	 * fade starts it, which gives it a new `startedAt`.
	 */
	let fadingStartedAt: number | null | undefined;
	let now = $state(Date.now());
	/** The file of a load that has run for `LOADING_SHOWN_AFTER_MS`, which the deck shows. */
	let shownLoadingFile = $state<string | null>(null);

	const song = $derived(deck?.song ?? null);
	// A string, so a new position doesn't start the wait again.
	const loadingFile = $derived(deck?.loadingFile ?? null);
	/** The file that loads while the deck has a song. */
	const nextFile = $derived(song === null ? null : shownLoadingFile);
	/**
	 * Whether the slider is on a line of its own, under the buttons. The deck can then be so low that
	 * the line of the next file has no room, so the artist makes way for it.
	 */
	const isNarrow = $derived(controlsWidth > 0 && controlsWidth < CONTROLS_WIDTH);
	const position = $derived(dragPosition ?? askedPosition ?? deck?.position ?? 0);
	const duration = $derived(deck?.duration ?? 0);
	/** The file of the song doesn't say it, and the deck has not found out yet. */
	const isLengthUnknown = $derived(song !== null && duration === 0);
	/** From 100 minutes on the times are a digit longer, which a small deck has no room for as it is. */
	const isLong = $derived(duration >= 100 * 60);
	const isReady = $derived(deck?.isReady === true);
	const isPlaying = $derived(deck?.isPlaying === true);
	const isFading = $derived(fadeEndsAt !== null);
	/** While the song fades out, the time left is the time left of the fade. */
	const remaining = $derived(
		fadeEndsAt === null ? Math.max(0, duration - position) : Math.max(0, fadeEndsAt - now) / 1000
	);
	const remainingClass = $derived(
		isPlaying && remaining > 0 && remaining < 10
			? 'text-danger-400'
			: isPlaying && remaining >= 10 && remaining < 30
				? 'text-secondary-400'
				: 'text-primary-200'
	);

	/** Linear gain 1 is 0 dB. */
	const UNITY_GAIN = 1;
	const volume = $derived(deck?.volume ?? UNITY_GAIN);
	const volumeLabel = $derived(
		volume === 0
			? m.deck_volume_silent()
			: m.deck_volume_db({
					decibels: new Intl.NumberFormat(getLocale(), {
						minimumFractionDigits: 1,
						maximumFractionDigits: 1,
						signDisplay: 'exceptZero'
					}).format(gainToDecibels(volume))
				})
	);

	const sideLabel = 'text-[0.5rem] leading-none tracking-widest text-primary-400 uppercase';

	const sliderValue = (event: Event) => Number((event.currentTarget as HTMLInputElement).value);

	const distanceTo = (seconds: number) => Math.abs((deck?.position ?? 0) - seconds);

	$effect(() => {
		if (askedPosition === null) return;
		if (song === null || deck?.loadId !== seekLoadId) {
			askedPosition = null;
			return;
		}
		const isThere = distanceTo(askedPosition) <= SEEK_LANDED_WITHIN;
		if (!leavesFirst) {
			if (isThere) askedPosition = null;
			return;
		}
		if (isThere) {
			lastThereAt = Date.now();
			return;
		}
		const secondsAway = (Date.now() - lastThereAt) / 1000;
		// This close, the deck only played on since it was there. Further away, the earlier seek has
		// landed, and the last one lands once the deck is back.
		const hasPlayedOn = distanceTo(askedPosition) <= 2 * SEEK_LANDED_WITHIN + secondsAway;
		if (!hasPlayedOn) {
			leavesFirst = false;
			return;
		}
		// When no seek runs any more, both have landed unseen.
		const isLoading = deck.loadingFile !== null;
		if (deck.isReady || (isLoading && secondsAway >= SEEK_DURING_LOAD_TAKES)) {
			askedPosition = null;
		}
	});

	$effect(() => {
		if (askedPosition === null || !isReady) return;
		const timer = setTimeout(() => (askedPosition = null), SEEK_SHOWN_AFTER_READY_MS);
		return () => clearTimeout(timer);
	});

	// A control that turns off loses the focus, and the window of the deck with it. Not through
	// `:focus`, which matches nothing while another app is in front.
	$effect(() => {
		void [song, loadingFile, duration, isPlaying, isFading];
		const focused = document.activeElement;
		if (focused?.matches(':disabled') && root?.contains(focused)) {
			root.focus({ preventScroll: true });
		}
	});

	$effect(() => {
		if (fadeEndsAt === null) return;
		if (fadingStartedAt === undefined && isPlaying) fadingStartedAt = deck?.startedAt ?? null;
		const isDropped =
			fadingStartedAt !== undefined && (!isPlaying || deck?.startedAt !== fadingStartedAt);
		if (song === null || isDropped) fadeEndsAt = null;
	});

	$effect(() => {
		if (fadeEndsAt === null) return;
		const timer = setInterval(() => {
			now = Date.now();
			if (fadeEndsAt !== null && now >= fadeEndsAt + FADE_GRACE_MS) fadeEndsAt = null;
		}, FADE_TICK_MS);
		return () => clearInterval(timer);
	});

	$effect(() => {
		const file = loadingFile;
		shownLoadingFile = null;
		if (file === null) return;
		const timer = setTimeout(() => (shownLoadingFile = file), LOADING_SHOWN_AFTER_MS);
		return () => clearTimeout(timer);
	});

	function stop() {
		askedPosition = null;
		fadeEndsAt = null;
		onstop();
	}

	function fadeOut() {
		now = Date.now();
		fadeEndsAt = now + fadeOutMs;
		fadingStartedAt = isPlaying ? (deck?.startedAt ?? null) : undefined;
		onfadeout();
	}

	function seek(seconds: number) {
		leavesFirst = askedPosition !== null && distanceTo(seconds) <= SEEK_LANDED_WITHIN;
		lastThereAt = Date.now();
		dragPosition = null;
		askedPosition = seconds;
		seekLoadId = deck?.loadId ?? null;
		Promise.resolve(onseek(seconds)).catch(() => {
			if (askedPosition === seconds) askedPosition = null;
		});
	}

	/** Only Shift alone and Ctrl alone change the step: every other combination keeps 5 seconds. */
	function keySeekSeconds(event: KeyboardEvent) {
		if (event.altKey || event.metaKey) return KEY_SEEK_SECONDS;
		if (event.shiftKey && !event.ctrlKey) return KEY_SEEK_FINE_SECONDS;
		if (event.ctrlKey && !event.shiftKey) return KEY_SEEK_COARSE_SECONDS;
		return KEY_SEEK_SECONDS;
	}

	/**
	 * ArrowLeft and ArrowRight seek wherever the focus is while this is the window in focus, also on
	 * the volume fader, which keeps ArrowUp and ArrowDown. A text field keeps its keys, and nothing
	 * gets through an open menu or dialog.
	 */
	function seekByKey(event: KeyboardEvent) {
		if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
		const isInTextField =
			event.target instanceof Element &&
			event.target.closest('input:not([type="range"]), textarea, select') !== null;
		const isMenuOrDialogOpen =
			document.querySelector('[role="menu"], [aria-modal="true"]') !== null;
		if (!inFocus || isInTextField || isMenuOrDialogOpen || song === null || duration === 0) return;
		event.preventDefault();
		const seconds = keySeekSeconds(event);
		const step = event.key === 'ArrowRight' ? seconds : -seconds;
		seek(Math.min(duration, Math.max(0, position + step)));
	}

	function preview(seconds: number) {
		dragPosition = seconds;
	}
</script>

<svelte:window onkeydown={seekByKey} />

{#if deck === undefined || deck.startFailed}
	<div
		class="flex h-full w-full items-center justify-center bg-primary-950 p-3 text-center text-sm text-primary-300"
	>
		{deck ? m.deck_start_failed() : m.deck_no_engine()}
	</div>
{:else}
	<div
		bind:this={root}
		tabindex="-1"
		class="relative flex h-full min-h-0 w-full min-w-0 overflow-hidden bg-primary-950 text-primary-100 select-none focus:outline-none"
	>
		<div
			class={[
				'absolute inset-x-0 top-0 h-0.5 origin-left bg-secondary-500 transition-transform duration-300',
				isPlaying ? 'scale-x-100' : 'scale-x-0'
			]}
		></div>

		<div class="flex min-h-0 min-w-0 flex-1 flex-col gap-1 overflow-y-auto py-1 pr-1 pl-1.5">
			<div class="flex min-w-0 items-start gap-2">
				<div class="min-w-0 flex-1">
					<div
						data-testid="deck-title"
						class="truncate text-sm leading-tight font-semibold select-text"
					>
						{#if song === null && shownLoadingFile !== null}
							{@render spinner()}{m.deck_loading({ file: shownLoadingFile })}
						{:else}
							{song?.title ?? m.deck_empty()}
						{/if}
					</div>
					<div
						data-testid="deck-artist"
						class={[
							'truncate text-primary-300 select-text',
							// As high as a line of the artist, and as small as the next file is elsewhere.
							isNarrow && nextFile !== null
								? 'text-[0.6rem] leading-[0.9375rem]'
								: 'text-xs leading-tight'
						]}
					>
						{#if isNarrow && nextFile !== null}
							{@render loadingNext(nextFile)}
						{:else}
							<!-- A plain space would collapse, and take the line with it. -->
							{song?.artist ?? '\u00a0'}
						{/if}
					</div>
				</div>
				{#if song && deck.isBuffering}
					<span class="shrink-0 text-xs text-warning-400">{m.deck_buffering()}</span>
				{/if}
			</div>

			<!-- Three columns that are as wide and as high for every text, so no time moves anything. A new
			time can be too wide for one pass, and must not make the deck scroll sideways: WebKitGTK leaves
			all of the deck too narrow after a scrollbar that came and went. -->
			<div
				class="@container grid grid-cols-3 overflow-hidden rounded border border-primary-800 bg-primary-900 px-0.5 py-0.5"
			>
				{@render time(m.deck_position(), formatTime(position), 'deck-position', 'text-primary-200')}
				{@render time(
					m.deck_duration(),
					isLengthUnknown ? m.deck_time_unknown() : formatTime(duration),
					'deck-duration',
					'text-primary-200'
				)}
				{@render time(
					m.deck_remaining(),
					isLengthUnknown && !isFading ? m.deck_time_unknown() : `-${formatTime(remaining)}`,
					'deck-remaining',
					remainingClass
				)}
			</div>

			<div class="flex flex-wrap items-center gap-x-1" bind:clientWidth={controlsWidth}>
				<IconButton
					icon={isPlaying ? faPause : faPlay}
					title={isPlaying ? m.deck_pause() : m.deck_play()}
					size="xs"
					disabled={song === null}
					active={isPlaying}
					activeVariant="success"
					onclick={isPlaying ? onpause : onplay}
				/>
				<IconButton
					icon={faStop}
					title={m.deck_stop()}
					size="xs"
					disabled={song === null}
					onclick={stop}
				/>
				<IconButton
					icon={faEject}
					title={m.deck_eject()}
					size="xs"
					destructive
					disabled={song === null && loadingFile === null}
					onclick={oneject}
				/>
				<IconButton
					icon={faArrowTrendDown}
					title={m.deck_fade_out()}
					size="xs"
					disabled={song === null || isFading}
					onclick={fadeOut}
				/>
				<input
					type="range"
					min="0"
					max={duration}
					step="0.1"
					value={position}
					disabled={song === null || duration === 0}
					aria-label={m.deck_seek()}
					class={['min-w-12 flex-1 accent-secondary-500 disabled:opacity-40', isNarrow && 'my-0']}
					oninput={(event) => preview(sliderValue(event))}
					onchange={(event) => seek(sliderValue(event))}
				/>
			</div>

			<!-- Always there, so the deck keeps its height when the line comes and goes. -->
			<div
				class={['truncate text-[0.6rem] leading-tight text-primary-300', isNarrow && 'hidden']}
				data-testid="deck-loading-next"
			>
				{#if !isNarrow && nextFile !== null}
					{@render loadingNext(nextFile)}
				{:else}
					&nbsp;
				{/if}
			</div>
		</div>

		<div class="flex gap-1.5 py-1 pr-1">
			<div class="flex w-10 flex-col items-center gap-1">
				<span class={sideLabel}>{m.deck_volume_short()}</span>
				<span
					data-testid="deck-volume"
					class="font-mono text-[0.5rem] leading-none whitespace-nowrap text-primary-200 tabular-nums"
				>
					{volumeLabel}
				</span>
				<div class="relative min-h-0 w-5 flex-1" bind:clientHeight={volumeTrackHeight}>
					<!-- Turned upright by hand: WebKitGTK ignores writing-mode on a range input. -->
					<input
						type="range"
						min="0"
						max="1"
						step="0.01"
						value={gainToPosition(volume)}
						aria-label={m.deck_volume()}
						aria-orientation="vertical"
						aria-valuetext={volumeLabel}
						class="absolute bottom-0 left-full h-5 origin-bottom-left -rotate-90 cursor-pointer accent-secondary-500"
						style:width="{volumeTrackHeight}px"
						oninput={(event) => onvolume(positionToGain(sliderValue(event)))}
						ondblclick={() => onvolume(UNITY_GAIN)}
					/>
				</div>
				<IconButton
					icon={faRotateLeft}
					title={m.deck_volume_reset()}
					size="xs"
					onclick={() => onvolume(UNITY_GAIN)}
				/>
			</div>
			{#if meter}
				<div class="flex w-3 flex-col gap-1">
					<span class={sideLabel}>{m.deck_level_short()}</span>
					<div class="min-h-0 flex-1">
						{@render meter()}
					</div>
				</div>
			{/if}
		</div>
	</div>
{/if}

<!-- Smaller than the text, so its line keeps its height. The circle turns inside the SVG: a turning
box with a border is painted on whole pixels but turns around its exact centre, so it wobbles. -->
{#snippet spinner()}
	<svg
		aria-hidden="true"
		data-testid="deck-spinner"
		viewBox="0 0 12 12"
		class="mr-1 inline-block size-[0.75em] overflow-visible align-baseline"
	>
		<circle
			class="origin-center animate-spin motion-reduce:animate-none"
			cx="6"
			cy="6"
			r="5.25"
			fill="none"
			stroke="currentColor"
			stroke-width="1.5"
			pathLength="4"
			stroke-dasharray="3 1"
			stroke-dashoffset="0.5"
		/>
	</svg>
{/snippet}

{#snippet loadingNext(file: string)}
	{@render spinner()}{m.deck_loading_next({ file })}
{/snippet}

{#snippet time(label: string, value: string, testId: string, valueClass: string)}
	<div class="flex flex-col text-center">
		<span class="text-[0.55rem] leading-none tracking-widest text-primary-300 uppercase">
			{label}
		</span>
		<span
			data-testid={testId}
			class={[
				'font-mono tabular-nums',
				isNarrow ? 'leading-[0.625rem]' : 'text-[0.7rem] leading-tight',
				isNarrow && (isLong ? 'text-[0.5rem]' : 'text-[0.55rem]'),
				isLong && '@max-[12rem]:font-sans',
				valueClass
			]}
		>
			{value}
		</span>
	</div>
{/snippet}
