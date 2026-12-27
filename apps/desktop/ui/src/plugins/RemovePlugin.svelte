<script lang="ts">
	import { Modal } from '@streamline/components';
	import { commands } from '../lib/bindings';
	import { m } from '../paraglide/messages.js';
	import { dropHeldKey, focusInPlace, isLeftOver } from './question-buttons';
	import { listOfNames } from './plugin-names';
	import type { PluginRemoval } from './plugin-removal.svelte';
	import PluginFacts from './PluginFacts.svelte';

	/** Asks whether to remove a plugin. The same size and places whatever happens. */
	let {
		removal,
		use,
		onAir,
		onclose
	}: {
		removal: PluginRemoval;
		/** What the plugin does now, as far as the user can notice. */
		use: 'inWindows' | 'inBackground' | 'none';
		onAir: boolean;
		onclose: () => void;
	} = $props();

	let step = $derived(removal.step);
	let neededBy = $state.raw<Record<string, string>[]>([]);

	$effect(() => {
		commands
			.pluginNeededBy(removal.moduleId)
			.then((names) => (neededBy = names))
			.catch((err) => console.warn('cannot find out which plugins need this one', err));
	});

	/** Nothing can cancel a removal, and when it fails the user has to read that. */
	function close() {
		if (step !== 'removing') onclose();
	}

	/** When the question comes from a menu, WebKit still scrolls to the button after this. Only
	`scrollTo` calls that off, also when the dialog is at its top. */
	function takeFocus(button: HTMLButtonElement) {
		focusInPlace(button);
		requestAnimationFrame(() => button.closest('[role="dialog"]')?.scrollTo(0, 0));
	}

	const buttonClass =
		'rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 not-aria-disabled:hover:bg-primary-700 focus:border-secondary-500 focus:outline-none aria-disabled:opacity-50';
</script>

<Modal title={m.plugin_remove_title()} onClose={close} width="34rem">
	<!-- In the tab order, so the keyboard can scroll a text that is longer than its place. -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
	<div
		role="group"
		aria-label={m.plugin_remove_title()}
		tabindex="0"
		class="h-48 shrink-0 overflow-y-auto rounded pr-3 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none"
	>
		<div role="status" class="flex flex-col gap-3 text-primary-100 select-text">
			{#if step === 'removing'}
				<p>{m.plugin_remove_removing()}</p>
			{:else}
				{#if step === 'failed'}
					<p class="text-danger-300">{m.plugin_remove_failed()}</p>
				{/if}
				{#if onAir}
					<p class="font-semibold text-warning-300">{m.plugin_remove_on_air()}</p>
				{/if}
				<p class="text-base font-semibold">{m.plugin_remove_question()}</p>
				{#if neededBy.length > 0}
					<p class="text-warning-300">
						{m.plugin_remove_needed_by({ names: listOfNames(neededBy) })}
					</p>
				{/if}
				{#if use === 'inWindows'}
					<p>{m.plugin_remove_in_use()}</p>
				{:else if use === 'inBackground'}
					<p>{m.plugin_remove_in_background()}</p>
				{/if}
			{/if}
		</div>
	</div>
	<PluginFacts
		label={m.plugin_remove_about()}
		facts={[
			{ label: m.plugin_install_name(), value: removal.name },
			{ label: m.plugin_install_id(), value: removal.moduleId }
		]}
	/>
	<label class="flex shrink-0 cursor-pointer items-start gap-2 text-primary-100">
		<input
			type="checkbox"
			class="mt-0.5 rounded border-primary-400 bg-primary-900 text-secondary-600 focus:ring-secondary-500"
			bind:checked={removal.keepsData}
			disabled={step === 'removing'}
		/>
		<span class="min-w-0">
			{m.plugin_remove_keep()}
			<span class="block text-xs text-primary-300">{m.plugin_remove_keep_hint()}</span>
		</span>
	</label>
	{#snippet actions()}
		<div class="contents" data-scrolls-along>
			<button
				type="button"
				class={buttonClass}
				aria-disabled={step === 'removing'}
				onclick={(event) => isLeftOver(event) || close()}
				onkeydown={dropHeldKey}
				{@attach takeFocus}
			>
				{m.plugin_install_cancel()}
			</button>
			<button
				type="button"
				class={buttonClass}
				aria-disabled={step === 'removing'}
				onclick={(event) => isLeftOver(event) || removal.remove()}
				onkeydown={dropHeldKey}
			>
				{m.plugin_remove_confirm()}
			</button>
		</div>
	{/snippet}
</Modal>
