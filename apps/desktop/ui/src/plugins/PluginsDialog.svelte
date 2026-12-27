<script lang="ts">
	import { Modal } from '@streamline/components';
	import type { ComponentProps } from 'svelte';
	import { m } from '../paraglide/messages.js';
	import PluginsPage from './PluginsPage.svelte';
	import { dropHeldKey, isLeftOver, takeFocus } from './question-buttons';

	/** The list of plugins in a dialog, until the Settings window has a page for it (#314). */
	let { list, onclose, ...page }: ComponentProps<typeof PluginsPage> & { onclose: () => void } =
		$props();

	let isPressedHere = false;
	let closeButton = $state<HTMLButtonElement>();

	/** What had the focus can go, as the button of a file once that is installed. */
	function keepFocus(content: HTMLElement) {
		const observer = new MutationObserver(() => {
			if (document.activeElement === document.body) closeButton?.focus();
		});
		observer.observe(content, { childList: true, subtree: true });
		return () => observer.disconnect();
	}

	/** The second click of a double-click on the dialog that was here before. Two clicks here count. */
	function dropLeftOver(event: MouseEvent) {
		if (!isLeftOver(event) || isPressedHere) return;
		event.preventDefault();
		event.stopPropagation();
	}
</script>

<svelte:window
	onmousedowncapture={(event) => (isPressedHere ||= !isLeftOver(event))}
	onclickcapture={dropLeftOver}
	onkeydowncapture={dropHeldKey}
/>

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
				onfocus={() => (list.place.control = undefined)}
				{@attach (button) => {
					if (!list.place.control) takeFocus(button);
				}}
			>
				{m.plugin_install_close()}
			</button>
		</div>
	{/snippet}
</Modal>
