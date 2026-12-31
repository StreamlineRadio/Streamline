<script lang="ts">
	import { Modal } from '@streamline/components';
	import type { ComponentProps } from 'svelte';
	import { m } from '../paraglide/messages.js';
	import PluginsPage from './PluginsPage.svelte';
	import { takeFocus } from './question-buttons';

	/** The list of plugins in a dialog, until the Settings window has a page for it (#314). */
	let { list, onclose, ...page }: ComponentProps<typeof PluginsPage> & { onclose: () => void } =
		$props();

	let closeButton = $state<HTMLButtonElement>();

	/** What had the focus can go, as the button of a file once that is installed. */
	function keepFocus(content: HTMLElement) {
		const dialog = content.closest<HTMLElement>('[role="dialog"]')!;
		const observer = new MutationObserver((changes) => {
			// What is over the list has the focus.
			if (dialog.hasAttribute('inert')) return;
			// The list as a whole gets it when what a dialog over it came from is gone by then.
			const isBackOnAll =
				document.activeElement === dialog && changes.some(({ type }) => type === 'attributes');
			if (isBackOnAll || document.activeElement === document.body) closeButton?.focus();
		});
		observer.observe(content, { childList: true, subtree: true });
		observer.observe(dialog, { attributeFilter: ['inert'] });
		return () => observer.disconnect();
	}
</script>

<Modal title={m.plugins_title()} onClose={onclose} width="42rem">
	<!-- The same size whatever is in the list: with the padding it takes all that the dialog has. -->
	<div class="h-[min(34rem,calc(70vh-2rem))] shrink-0" {@attach keepFocus}>
		<PluginsPage {list} {...page} />
	</div>
	{#snippet actions()}
		<div class="contents" data-scrolls-along>
			<button
				bind:this={closeButton}
				type="button"
				class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
				onclick={onclose}
				{@attach takeFocus}
			>
				{m.plugin_install_close()}
			</button>
		</div>
	{/snippet}
</Modal>
