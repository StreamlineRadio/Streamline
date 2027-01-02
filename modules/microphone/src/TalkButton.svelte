<script lang="ts">
	import { faMicrophone } from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { onDestroy } from 'svelte';
	import { m } from './paraglide/messages.js';

	interface Props {
		isLive: boolean;
		canTalk: boolean;
		ondown: () => void;
		onup: () => void;
	}

	const { isLive, canTalk, ondown, onup }: Props = $props();

	/** What the user holds the button with: a pointer by its id, or a key. */
	let heldWith: number | string | undefined;

	function press(hand: number | string) {
		if (heldWith !== undefined || !canTalk) return;
		heldWith = hand;
		ondown();
	}

	function letGo() {
		if (heldWith === undefined) return;
		heldWith = undefined;
		onup();
	}

	function letGoOf(hand: number | string) {
		if (heldWith === hand) letGo();
	}

	function pressByPointer(event: PointerEvent & { currentTarget: HTMLButtonElement }) {
		if (event.button !== 0) return;
		// The page then hears of the release outside its window too.
		event.currentTarget.setPointerCapture(event.pointerId);
		press(event.pointerId);
	}

	function pressByKey(event: KeyboardEvent) {
		if (event.key !== ' ' && event.key !== 'Enter') return;
		event.preventDefault();
		if (!event.repeat) press(event.code);
	}

	/** The system can keep a release to itself, as when a menu opens or the screen locks. */
	function missedRelease(event: PointerEvent) {
		if ((event.buttons & 1) === 0) letGoOf(event.pointerId);
	}

	onDestroy(letGo);
</script>

<svelte:window
	onblur={letGo}
	onpointerupcapture={(event) => letGoOf(event.pointerId)}
	onpointercancelcapture={(event) => letGoOf(event.pointerId)}
	onpointermovecapture={missedRelease}
	onkeyupcapture={(event) => letGoOf(event.code)}
/>
<svelte:document
	onvisibilitychange={() => {
		if (document.hidden) letGo();
	}}
/>

<!-- Not `disabled`: a button that is off hears nothing, also not that the user lets go of it. -->
<button
	type="button"
	aria-label={m.microphone_hold()}
	aria-pressed={isLive}
	aria-disabled={!canTalk}
	onpointerdown={pressByPointer}
	onlostpointercapture={(event) => letGoOf(event.pointerId)}
	onkeydown={pressByKey}
	onblur={letGo}
	oncontextmenu={(event) => event.preventDefault()}
	class={[
		'relative grid size-[min(100cqw,100cqh,9.5rem)] touch-none place-items-center rounded-full border-2 transition-colors duration-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-secondary-300 aria-disabled:cursor-no-drop',
		isLive
			? 'border-danger-300 bg-danger-600 text-white'
			: canTalk
				? 'border-primary-600 bg-primary-800 text-primary-100 hover:border-secondary-500 active:bg-primary-700'
				: 'border-primary-800 bg-primary-900 text-primary-500'
	]}
>
	{#if isLive}
		<!-- It grows over what is around the button, and must not take the clicks there. -->
		<span
			class="pointer-events-none absolute inset-0 animate-ping rounded-full bg-danger-500/40 motion-reduce:hidden"
			data-testid="microphone-ping"
		></span>
	{/if}
	<span class="relative flex flex-col items-center gap-1.5">
		<FontAwesomeIcon icon={faMicrophone} class="text-3xl [@container(max-height:5rem)]:text-lg" />
		<!-- The words of both, not shown, keep the icon in its place. -->
		<span
			class="grid text-[0.65rem] font-bold tracking-[0.18em] uppercase *:[grid-area:1/1] [@container(max-height:5rem)]:hidden [@container(max-width:5rem)]:hidden"
			aria-hidden="true"
		>
			<span class={{ invisible: isLive }}>{m.microphone_hold_short()}</span>
			<span class={{ invisible: !isLive }}>{m.microphone_live()}</span>
		</span>
	</span>
</button>
