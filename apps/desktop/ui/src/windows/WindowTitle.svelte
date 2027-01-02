<script lang="ts">
	import { tick } from 'svelte';
	import { isolated } from '../modules/shown-text';
	import { m } from '../paraglide/messages.js';
	import PluginTooltip from './PluginTooltip.svelte';
	import { Pointing } from './pointing.svelte';

	/**
	 * The title in the title bar of a window, which also takes hold of it. A double click or Enter
	 * turns it into a field for the name. Pointing at it for a while tells which plugin the window is of.
	 */
	let {
		title,
		name,
		moduleName,
		pluginName,
		onrename
	}: {
		/** What the title bar shows: the name of the module, and that of the window when it has one. */
		title: string;
		/** The name the user or the app gave the window. */
		name: string;
		/** What a window without a name is called. */
		moduleName: string;
		/** Of a window that isn't of a built-in module. */
		pluginName?: string;
		onrename: (name: string) => void;
	} = $props();

	let isRenaming = $state(false);
	let titleButton = $state<HTMLButtonElement>();
	let titleText = $state<HTMLElement>();

	const pointing = new Pointing();
	const descriptionId = $props.id();
	const plugin = $derived(
		pluginName === undefined ? undefined : m.window_plugin({ name: isolated(pluginName) })
	);
	let isCut = $state(false);

	// Again for a new title, as soon as the title bar has it.
	$effect(() => {
		if (!pointing.at || !titleText || !title) return;
		// Not `scrollWidth`, which is rounded: the end can be cut off for less than a pixel.
		const widthOf = (element: Element) => element.getBoundingClientRect().width;
		isCut = widthOf(titleText) > widthOf(titleText.parentElement!);
	});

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
		class="min-w-0 flex-1 cursor-[inherit] rounded-tl-lg px-3 text-left text-xs leading-8 font-medium text-primary-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:ring-inset"
		title={plugin ? undefined : m.window_rename_hint()}
		aria-describedby={plugin && descriptionId}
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
		{@attach plugin !== undefined && pointing.attach}
	>
		<span class="block truncate">
			<span
				bind:this={titleText}
				class="cursor-text in-data-dragging:cursor-[inherit]"
				data-title-text
			>
				{title}
			</span>
		</span>
	</button>
	{#if plugin}
		<span id={descriptionId} hidden>{plugin}. {m.window_rename_hint()}</span>
		{#if pointing.at}
			<PluginTooltip title={isCut ? title : undefined} {plugin} anchor={pointing.at} />
		{/if}
	{/if}
{/if}
