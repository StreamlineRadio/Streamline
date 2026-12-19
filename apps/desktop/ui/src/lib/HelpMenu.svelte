<script lang="ts">
	import { m } from '../paraglide/messages.js';
	import { commands } from './bindings';

	let { version }: { version: string } = $props();

	const menuId = $props.id();

	const actions = [
		{
			id: 'documentation',
			label: m.help_documentation,
			open: () => commands.openHelpLink('documentation')
		},
		{
			id: 'report-issue',
			label: m.help_report_issue,
			open: () => commands.openHelpLink('reportIssue')
		},
		{
			id: 'check-updates',
			label: m.help_check_updates,
			open: () => commands.openHelpLink('releases')
		},
		{ id: 'logs', label: m.help_open_logs, open: () => commands.openLogsFolder(), apart: true }
	];

	let isOpen = $state(false);
	let wrapperElement = $state<HTMLElement>();
	let triggerElement = $state<HTMLButtonElement>();
	let menuElement = $state<HTMLElement>();

	const enabledItems = () =>
		Array.from(menuElement?.querySelectorAll<HTMLElement>('button[role="menuitem"]') ?? []);

	$effect(() => {
		if (isOpen) enabledItems()[0]?.focus();
	});

	function close() {
		isOpen = false;
		triggerElement?.focus();
	}

	function choose(action: (typeof actions)[number]) {
		close();
		action.open().catch((err) => console.warn(`cannot open ${action.id}`, err));
	}

	function handleKeydown(event: KeyboardEvent) {
		const items = enabledItems();
		const currentIndex = items.indexOf(document.activeElement as HTMLElement);
		const target = {
			ArrowDown: items[(currentIndex + 1) % items.length],
			ArrowUp: items[(currentIndex - 1 + items.length) % items.length],
			Home: items[0],
			End: items[items.length - 1]
		}[event.key];
		if (target) {
			event.preventDefault();
			target.focus();
		} else if (event.key === 'Tab') {
			isOpen = false;
		}
	}

	function handleWindowKeydown(event: KeyboardEvent) {
		if (event.key === 'Escape' && isOpen) close();
	}

	function handleWindowMousedown(event: MouseEvent) {
		if (isOpen && !wrapperElement?.contains(event.target as Node)) isOpen = false;
	}
</script>

<svelte:window onkeydown={handleWindowKeydown} onmousedown={handleWindowMousedown} />

<div bind:this={wrapperElement} class="relative pb-1">
	<button
		bind:this={triggerElement}
		type="button"
		data-testid="help-menu-button"
		aria-haspopup="menu"
		aria-expanded={isOpen}
		aria-controls={isOpen ? menuId : undefined}
		class="rounded px-2 py-1 text-xs text-primary-200 hover:bg-primary-800 hover:text-primary-50 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none aria-expanded:bg-primary-800 aria-expanded:text-primary-50"
		onclick={() => (isOpen = !isOpen)}
	>
		{m.help_menu()}
	</button>
	{#if isOpen}
		<div
			bind:this={menuElement}
			id={menuId}
			role="menu"
			tabindex="-1"
			aria-label={m.help_menu()}
			class="absolute top-full right-0 z-40 w-56 rounded border border-primary-700 bg-primary-900 py-1 shadow-xl"
			onkeydown={handleKeydown}
		>
			<div
				role="menuitem"
				aria-disabled="true"
				class="px-3 py-1.5 text-xs text-primary-400"
				data-testid="help-version"
			>
				{m.help_version({ version })}
			</div>
			<div role="separator" class="my-1 h-px bg-primary-800"></div>
			{#each actions as action (action.id)}
				{#if action.apart}
					<div role="separator" class="my-1 h-px bg-primary-800"></div>
				{/if}
				<button
					type="button"
					role="menuitem"
					tabindex="-1"
					data-testid="help-{action.id}"
					class="block w-full px-3 py-1.5 text-left text-xs text-primary-100 hover:bg-primary-800 focus:bg-primary-800 focus:outline-none"
					onclick={() => choose(action)}
				>
					{action.label()}
				</button>
			{/each}
		</div>
	{/if}
</div>
