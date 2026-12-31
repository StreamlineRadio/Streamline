<script lang="ts">
	import { tick } from 'svelte';
	import { m } from '../paraglide/messages.js';

	/**
	 * The title in the title bar of a window, which also takes hold of it. A double click or Enter
	 * turns it into a field for the name.
	 */
	let {
		title,
		isKnown,
		name,
		moduleName,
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
		onrename: (name: string) => void;
	} = $props();

	let isRenaming = $state(false);
	let titleButton = $state<HTMLButtonElement>();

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
	}
</script>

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
		class="min-w-0 flex-1 cursor-[inherit] truncate rounded-tl-lg px-3 text-left text-xs leading-8 font-medium text-primary-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:ring-inset"
		title={m.window_rename_hint()}
		data-drag-handle
		ondblclick={() => (isRenaming = true)}
		onclick={(event) => {
			// Not from the mouse, which takes hold of the window here.
			if (event.detail === 0) isRenaming = true;
		}}
		onkeydown={(event) => {
			// The Enter that saved the name, while it is still held, doesn't open the field again.
			if (event.key === 'Enter' && event.repeat) event.preventDefault();
		}}
	>
		<span
			class="cursor-text in-data-dragging:cursor-[inherit]"
			data-title-pending={isKnown ? undefined : ''}
		>
			{title}
		</span>
	</button>
{/if}
