<script lang="ts">
	import { tick } from 'svelte';
	import { m } from '../paraglide/messages.js';
	import type { Rect } from './geometry';
	import WholeTitle from './WholeTitle.svelte';

	/**
	 * The title in the title bar of a window, which also takes hold of it. A double click or Enter
	 * turns it into a field for the name. A title that is cut shows in full while the pointer or the focus
	 * of the keyboard is on it, until the user presses a button of the mouse or the window moves.
	 */
	let {
		title,
		isKnown,
		name,
		moduleName,
		windowRect,
		onrename
	}: {
		/** What the title bar shows: the name of the module, and that of the window when it has one. */
		title: string;
		/** Whether that is all of it. */
		isKnown: boolean;
		/** The name the user or the app gave the window. */
		name: string;
		/** What a window without a name is called. */
		moduleName: string;
		windowRect: Rect;
		onrename: (name: string) => void;
	} = $props();

	let isRenaming = $state(false);
	let titleButton = $state<HTMLButtonElement>();
	let titleText = $state<HTMLElement>();
	/** Text, because the window gets a new rectangle with the same numbers when it comes to the front. */
	const place = $derived(
		[windowRect.x, windowRect.y, windowRect.width, windowRect.height].join(' ')
	);
	/** Where the title was, and its window, when all of it came to show beside it. */
	let shownAt = $state.raw<{ title: DOMRect; place: string }>();
	const wholeTitleAt = $derived(shownAt?.place === place ? shownAt.title : undefined);
	const wholeTitleId = $props.id();
	/**
	 * Not from `event.buttons`: when a window that is dragged comes under the pointer again, WebKit makes
	 * up a move of the mouse with no button down.
	 */
	let isButtonDown = false;

	function showWholeTitle() {
		if (isButtonDown) return;
		// Not `scrollWidth`, which is rounded: the end can be cut for less than a pixel.
		const { width } = titleText!.getBoundingClientRect();
		const isCut = width > titleText!.parentElement!.getBoundingClientRect().width;
		shownAt = isCut ? { title: titleButton!.getBoundingClientRect(), place } : undefined;
	}

	const hideWholeTitle = () => (shownAt = undefined);

	function press() {
		isButtonDown = true;
		hideWholeTitle();
	}

	const letGo = () => (isButtonDown = false);

	function rename() {
		hideWholeTitle();
		isRenaming = true;
	}

	const selectAll = (field: HTMLInputElement) => {
		field.focus();
		field.select();
	};

	/** The field can be gone already: a browser may take the focus out of it as it goes. */
	function finish(field: HTMLInputElement) {
		if (!isRenaming) return;
		isRenaming = false;
		onrename(field.value);
	}

	async function handleKeydown(event: KeyboardEvent & { currentTarget: HTMLInputElement }) {
		if (event.isComposing || (event.key !== 'Enter' && event.key !== 'Escape')) return;
		// The title has the focus before the browser is done with the key, and Enter would press it.
		event.preventDefault();
		if (event.repeat) return;
		if (event.key === 'Enter') finish(event.currentTarget);
		isRenaming = false;
		await tick();
		titleButton?.focus();
		// The user just saw all of it.
		hideWholeTitle();
	}
</script>

<svelte:window
	onpointerdowncapture={press}
	onpointerupcapture={letGo}
	onpointercancelcapture={letGo}
/>

{#if isRenaming}
	<input
		type="text"
		class="mx-2 h-6 min-w-0 flex-1 rounded border border-primary-700 bg-primary-950 px-1.5 py-0 text-xs font-medium text-primary-100 focus:border-secondary-500 focus:ring-0 focus:outline-none"
		value={name}
		placeholder={moduleName}
		aria-label={m.window_name()}
		maxlength="100"
		spellcheck="false"
		autocomplete="off"
		onkeydown={handleKeydown}
		onblur={(event) => {
			// Another app has the focus now: the user can go on with the name after that.
			if (document.hasFocus()) finish(event.currentTarget);
		}}
		{@attach selectAll}
	/>
{:else}
	<button
		bind:this={titleButton}
		type="button"
		class="min-w-0 flex-1 cursor-[inherit] rounded-tl-lg px-3 text-left text-xs leading-8 font-medium text-primary-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:ring-inset"
		title={wholeTitleAt ? undefined : m.window_rename_hint()}
		aria-describedby={wholeTitleAt ? wholeTitleId : undefined}
		data-drag-handle
		onpointerenter={showWholeTitle}
		onpointerleave={hideWholeTitle}
		onfocus={(event) => {
			if (event.currentTarget.matches(':focus-visible')) showWholeTitle();
		}}
		onblur={hideWholeTitle}
		ondblclick={rename}
		onclick={(event) => {
			// Not from the mouse, which takes hold of the window here.
			if (event.detail === 0) rename();
		}}
		onkeydown={(event) => {
			if (event.key === 'Escape') hideWholeTitle();
			// The Enter that saved the name, while it is still held, doesn't open the field again.
			if (event.key === 'Enter' && event.repeat) event.preventDefault();
		}}
	>
		<span class="block truncate">
			<span
				bind:this={titleText}
				class="cursor-text in-data-dragging:cursor-[inherit]"
				data-title-text
				data-title-pending={isKnown ? undefined : ''}
			>
				{title}
			</span>
		</span>
	</button>
	{#if wholeTitleAt}
		<WholeTitle id={wholeTitleId} {title} anchor={wholeTitleAt} />
	{/if}
{/if}
