<script lang="ts" module>
	export interface MenuEntry {
		id: string;
		label: string;
		/** A radio or check entry shows whether it is on. An info entry is text only. */
		kind?: 'action' | 'radio' | 'check' | 'info';
		checked?: boolean;
		/** Draws a line above the entry. */
		apart?: boolean;
		onchoose?: () => void;
	}

	export interface Menu {
		id: string;
		label: string;
		entries: MenuEntry[];
		/** The title shows, and no menu opens. */
		disabled?: boolean;
	}
</script>

<script lang="ts">
	import { tick } from 'svelte';
	import { m } from '../paraglide/messages.js';

	let { menus }: { menus: Menu[] } = $props();

	const barId = $props.id();
	/** How close to the edge of the window a menu may come. */
	const MARGIN = 8;

	const ROLES = { action: 'menuitem', radio: 'menuitemradio', check: 'menuitemcheckbox' } as const;

	let barElement = $state<HTMLElement>();
	let openId = $state<string>();
	let lastFocusedId = $state<string>();

	const enabledMenus = $derived(menus.filter((menu) => !menu.disabled));
	const tabStopId = $derived(
		enabledMenus.find((menu) => menu.id === lastFocusedId)?.id ?? enabledMenus[0]?.id
	);

	const menuDomId = (menuId: string) => `${barId}-${menuId}`;
	const titleOf = (menuId: string) =>
		barElement?.querySelector<HTMLElement>(`[data-title="${menuId}"]`);
	const entriesOf = (menuId: string) =>
		Array.from(
			barElement?.querySelectorAll<HTMLElement>(`[data-menu="${menuId}"] [role="menu"] button`) ??
				[]
		);

	async function open(menuId: string, focus: 'first' | 'last' | 'title') {
		if (menus.find((menu) => menu.id === menuId)?.disabled) return;
		openId = menuId;
		await tick();
		const entries = entriesOf(menuId);
		const target = { first: entries[0], last: entries.at(-1), title: undefined }[focus];
		(target ?? titleOf(menuId))?.focus();
	}

	function close() {
		if (openId === undefined) return;
		const menuId = openId;
		openId = undefined;
		titleOf(menuId)?.focus();
	}

	/** Goes to another title: with a menu open, that menu opens. */
	function goTo(menuId: string) {
		if (openId === undefined) titleOf(menuId)?.focus();
		else open(menuId, 'first');
	}

	function neighbour(menuId: string, step: 1 | -1) {
		const index = enabledMenus.findIndex((menu) => menu.id === menuId);
		return enabledMenus[(index + step + enabledMenus.length) % enabledMenus.length]?.id ?? menuId;
	}

	function choose(entry: MenuEntry) {
		close();
		entry.onchoose?.();
	}

	function handleKeydown(event: KeyboardEvent) {
		if (event.altKey || event.ctrlKey || event.metaKey) return;
		const target = event.target as HTMLElement;
		const menuId = target.closest<HTMLElement>('[data-menu]')?.dataset.menu;
		if (!menuId) return;
		const onTitle = target.hasAttribute('data-title');
		const entries = entriesOf(menuId);
		const position = entries.indexOf(document.activeElement as HTMLElement);
		const nextEntry = (step: number) =>
			entries[(position + step + entries.length) % entries.length];

		switch (event.key) {
			case 'ArrowRight':
				goTo(neighbour(menuId, 1));
				break;
			case 'ArrowLeft':
				goTo(neighbour(menuId, -1));
				break;
			case 'ArrowDown':
				if (onTitle) open(menuId, 'first');
				else nextEntry(1)?.focus();
				break;
			case 'ArrowUp':
				if (onTitle) open(menuId, 'last');
				else nextEntry(-1)?.focus();
				break;
			case 'Home':
				if (onTitle) goTo(enabledMenus[0].id);
				else entries[0]?.focus();
				break;
			case 'End':
				if (onTitle) goTo(enabledMenus[enabledMenus.length - 1].id);
				else entries.at(-1)?.focus();
				break;
			case 'Enter':
				if (onTitle) open(menuId, 'first');
				else if (target.matches('button')) target.click();
				else return;
				break;
			case 'Tab':
				// Not cancelled: the browser goes on from the title.
				close();
				return;
			default:
				return;
		}
		event.preventDefault();
	}

	function handleFocusin(event: FocusEvent) {
		const menuId = (event.target as HTMLElement).closest<HTMLElement>('[data-menu]')?.dataset.menu;
		if (menuId) lastFocusedId = menuId;
	}

	function handleWindowKeydown(event: KeyboardEvent) {
		if (event.key === 'Escape') close();
	}

	function handleWindowMousedown(event: MouseEvent) {
		if (openId !== undefined && !barElement?.contains(event.target as Node)) openId = undefined;
	}

	function hover(menuId: string) {
		if (openId !== undefined && openId !== menuId) open(menuId, 'title');
	}

	/** A menu that reaches past the right edge of a small window moves left, and never grows past it. */
	function keepInView(menuElement: HTMLElement) {
		const overflow = menuElement.getBoundingClientRect().right - (window.innerWidth - MARGIN);
		if (overflow > 0) menuElement.style.translate = `${-overflow}px`;
	}
</script>

<svelte:window onkeydown={handleWindowKeydown} onmousedown={handleWindowMousedown} />

<div
	bind:this={barElement}
	role="menubar"
	tabindex="-1"
	aria-label={m.menu_bar()}
	class="relative z-40 flex shrink-0 items-center gap-1 border-b border-primary-800 px-2 py-0.5 focus:outline-none"
	onkeydown={handleKeydown}
	onfocusin={handleFocusin}
>
	{#each menus as menu (menu.id)}
		<div role="none" class="relative" data-menu={menu.id}>
			<button
				type="button"
				role="menuitem"
				data-title={menu.id}
				data-testid="menu-{menu.id}"
				aria-haspopup="menu"
				aria-expanded={openId === menu.id}
				aria-controls={openId === menu.id ? menuDomId(menu.id) : undefined}
				disabled={menu.disabled}
				tabindex={menu.id === tabStopId ? 0 : -1}
				class="rounded px-2 py-1 text-xs text-primary-200 hover:bg-primary-800 hover:text-primary-50 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none disabled:text-primary-500 disabled:hover:bg-transparent enabled:aria-expanded:bg-primary-800 enabled:aria-expanded:text-primary-50"
				onclick={() => (openId === menu.id ? close() : open(menu.id, 'first'))}
				onpointerenter={() => hover(menu.id)}
			>
				{menu.label}
			</button>
			{#if openId === menu.id}
				<div
					id={menuDomId(menu.id)}
					role="menu"
					tabindex="-1"
					aria-label={menu.label}
					class="absolute top-full left-0 z-40 max-h-[calc(100vh-3rem)] w-max max-w-[calc(100vw-1rem)] min-w-56 overflow-y-auto rounded border border-primary-700 bg-primary-900 py-1 shadow-xl"
					{@attach keepInView}
				>
					{#each menu.entries as entry (entry.id)}
						{#if entry.apart}
							<div role="separator" class="my-1 h-px bg-primary-800"></div>
						{/if}
						{#if entry.kind === 'info'}
							<div
								role="menuitem"
								aria-disabled="true"
								data-testid="menu-{menu.id}-{entry.id}"
								class="max-w-72 px-3 py-1.5 text-xs text-primary-400"
							>
								{entry.label}
							</div>
						{:else}
							{@const kind = entry.kind ?? 'action'}
							<button
								type="button"
								role={ROLES[kind]}
								aria-checked={kind === 'action' ? undefined : entry.checked === true}
								tabindex="-1"
								data-testid="menu-{menu.id}-{entry.id}"
								class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-xs text-primary-100 hover:bg-primary-800 focus:bg-primary-800 focus:outline-none"
								onclick={() => choose(entry)}
							>
								{#if kind !== 'action'}
									<span class="inline-flex size-3 shrink-0 items-center justify-center">
										{#if entry.checked}
											<svg viewBox="0 0 16 16" class="size-3" aria-hidden="true">
												{#if kind === 'radio'}
													<circle cx="8" cy="8" r="3" fill="currentColor" />
												{:else}
													<path
														d="M3 8.5l3.5 3.5L13 4.5"
														fill="none"
														stroke="currentColor"
														stroke-width="2"
													/>
												{/if}
											</svg>
										{/if}
									</span>
								{/if}
								{entry.label}
							</button>
						{/if}
					{/each}
				</div>
			{/if}
		</div>
	{/each}
</div>
