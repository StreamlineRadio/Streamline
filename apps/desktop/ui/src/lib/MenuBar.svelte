<script lang="ts" module>
	import type { IconDefinition } from '@fortawesome/fontawesome-svg-core';

	export interface MenuEntry {
		id: string;
		label: string;
		/** Shows before the label of an action. Screen readers skip it. */
		icon?: IconDefinition;
		/** A radio or check entry shows whether it is on. An info entry is text only. */
		kind?: 'action' | 'radio' | 'check' | 'info';
		checked?: boolean;
		/** Draws a line above the entry. */
		apart?: boolean;
		/** The entry shows, and can't be chosen or opened. */
		disabled?: boolean;
		onchoose?: () => void;
		/** Makes the entry open a submenu beside it. One level: these entries have no submenu. */
		entries?: MenuEntry[];
	}

	export interface Menu {
		id: string;
		label: string;
		entries: MenuEntry[];
	}
</script>

<script lang="ts">
	import { tick } from 'svelte';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { m } from '../paraglide/messages.js';

	let { menus }: { menus: Menu[] } = $props();

	const barId = $props.id();
	/** How close to the edge of the window a menu may come. */
	const MARGIN = 8;
	/** What a submenu that lies over its menu leaves free of it, for the pointer to go on to the other entries. */
	const FREE_MENU_WIDTH = 72;
	/** The padding above the entries of a menu, so that a submenu's first entry lines up with its parent. */
	const MENU_PADDING = 4;

	const ROLES = { action: 'menuitem', radio: 'menuitemradio', check: 'menuitemcheckbox' } as const;

	/** Pointers that point from afar: a touch has no hover, and the tap that follows does the opening. */
	const POINTERS_WITHOUT_HOVER = ['touch', 'pen'];

	let barElement = $state<HTMLElement>();
	let openId = $state<string>();
	let openSubmenuId = $state<string>();
	let lastFocusedId = $state<string>();
	let dialogOpen = $state(hasDialog());
	/** The menu whose title had the focus when a dialog took it. */
	let menuBehindDialog: string | undefined;
	let viewport = $state(measureViewport());

	const tabStopId = $derived(menus.find((menu) => menu.id === lastFocusedId)?.id ?? menus[0]?.id);

	function hasDialog() {
		return document.querySelector('[data-modal]') !== null;
	}

	function measureViewport() {
		return { width: window.innerWidth, height: window.innerHeight };
	}

	const domId = (...parts: string[]) => [barId, ...parts].join('-');
	const titleOf = (menuId: string) =>
		barElement?.querySelector<HTMLElement>(`[data-title="${menuId}"]`);
	const submenuParentOf = (entryId: string) =>
		barElement?.querySelector<HTMLElement>(`[data-submenu-parent="${entryId}"]`);
	const entriesIn = (menuElement?: Element | null) =>
		Array.from(menuElement?.querySelectorAll<HTMLElement>('button:not(:disabled)') ?? []);
	const rootMenuOf = (menuId: string) =>
		barElement?.querySelector(`[data-menu="${menuId}"] [data-level="root"]`);
	const openSubmenuElement = () => barElement?.querySelector('[data-level="sub"]');

	async function open(menuId: string, focus: 'first' | 'last' | 'title') {
		openId = menuId;
		openSubmenuId = undefined;
		await tick();
		const entries = entriesIn(rootMenuOf(menuId));
		const target = { first: entries[0], last: entries.at(-1), title: undefined }[focus];
		(target ?? titleOf(menuId))?.focus();
	}

	function close() {
		if (openId === undefined) return;
		const menuId = openId;
		openId = undefined;
		openSubmenuId = undefined;
		titleOf(menuId)?.focus();
	}

	async function openSubmenu(entryId: string, focus: boolean) {
		openSubmenuId = entryId;
		if (!focus) return;
		await tick();
		entriesIn(openSubmenuElement())[0]?.focus();
	}

	function openSubmenuOf(entry: MenuEntry, focus: boolean) {
		if (!entry.disabled) openSubmenu(entry.id, focus);
	}

	function closeSubmenu(focusParent: boolean) {
		if (openSubmenuId === undefined) return;
		const parent = submenuParentOf(openSubmenuId);
		openSubmenuId = undefined;
		if (focusParent) parent?.focus();
	}

	/** Goes to another title: with a menu open, that menu opens. */
	function goTo(menuId: string) {
		if (openId === undefined) titleOf(menuId)?.focus();
		else open(menuId, 'first');
	}

	function neighbour(menuId: string, step: 1 | -1) {
		const index = menus.findIndex((menu) => menu.id === menuId);
		return menus[(index + step + menus.length) % menus.length].id;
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
		const entries = entriesIn(target.closest('[role="menu"]'));
		const position = entries.indexOf(document.activeElement as HTMLElement);
		const nextEntry = (step: 1 | -1) => {
			if (position === -1) return step === 1 ? entries[0] : entries.at(-1);
			return entries[(position + step + entries.length) % entries.length];
		};

		// WebKitGTK names Shift+Tab `Unidentified`.
		switch (event.code === 'Tab' ? 'Tab' : event.key) {
			case 'ArrowRight':
				if (target.hasAttribute('data-submenu-parent')) target.click();
				else goTo(neighbour(menuId, 1));
				break;
			case 'ArrowLeft':
				if (openSubmenuId !== undefined) closeSubmenu(true);
				else goTo(neighbour(menuId, -1));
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
				if (onTitle) goTo(menus[0].id);
				else entries[0]?.focus();
				break;
			case 'End':
				if (onTitle) goTo(menus[menus.length - 1].id);
				else entries.at(-1)?.focus();
				break;
			case 'Enter':
				if (event.repeat) break;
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

	function handleFocusout({ relatedTarget }: FocusEvent) {
		const isTakenByDialog =
			relatedTarget instanceof Element && relatedTarget.closest('[data-modal]');
		menuBehindDialog = isTakenByDialog ? lastFocusedId : undefined;
	}

	function handleWindowKeydown(event: KeyboardEvent) {
		if (event.key !== 'Escape') return;
		if (openSubmenuId !== undefined) closeSubmenu(true);
		else close();
	}

	function handleWindowMousedown(event: MouseEvent) {
		const target = event.target as HTMLElement;
		if (target === barElement) {
			event.preventDefault();
			close();
		} else if (!target.closest('[data-menu]')) {
			openId = undefined;
			openSubmenuId = undefined;
		}
	}

	/**
	 * A dialog that covers the page takes the bar too: it closes its menu and can't be used until the
	 * dialog is gone. A dialog of a module window leaves the bar alone.
	 */
	async function syncDialog() {
		dialogOpen = hasDialog();
		if (dialogOpen) {
			openId = undefined;
			openSubmenuId = undefined;
		} else if (menuBehindDialog !== undefined) {
			const menuId = menuBehindDialog;
			menuBehindDialog = undefined;
			// The dialog gives the focus back when it closes, but the bar can't take it before this.
			await tick();
			if (document.activeElement === document.body) titleOf(menuId)?.focus();
		}
	}

	$effect(() => {
		const observer = new MutationObserver(syncDialog);
		observer.observe(document.body, { childList: true, subtree: true });
		return () => observer.disconnect();
	});

	function hover(event: PointerEvent, menuId: string) {
		if (POINTERS_WITHOUT_HOVER.includes(event.pointerType)) return;
		if (openId !== undefined && openId !== menuId) open(menuId, 'title');
	}

	function hoverSubmenuParent(event: PointerEvent, entry: MenuEntry) {
		if (POINTERS_WITHOUT_HOVER.includes(event.pointerType) || entry.disabled) return;
		// Without this the focus would go with the other submenu, and the menu would get no more keys.
		if (openSubmenuId !== entry.id && openSubmenuElement()?.contains(document.activeElement)) {
			submenuParentOf(entry.id)?.focus();
		}
		openSubmenu(entry.id, false);
	}

	/** Leaving the entry of a submenu for the submenu doesn't close it. Only another entry of the menu does. */
	function hoverEntryWithoutSubmenu(event: PointerEvent) {
		if (POINTERS_WITHOUT_HOVER.includes(event.pointerType)) return;
		closeSubmenu(openSubmenuElement()?.contains(document.activeElement) ?? false);
	}

	/** A menu that reaches past the right edge of a small window moves left, and never grows past it. */
	function keepInView(menuElement: HTMLElement) {
		menuElement.style.translate = '';
		const overflow = menuElement.getBoundingClientRect().right - (viewport.width - MARGIN);
		if (overflow > 0) menuElement.style.translate = `${-overflow}px`;
	}

	/**
	 * A submenu opens beside its entry, on the other side where the window has no room, and stays
	 * inside the window. Where neither side has room it lies over its menu, but never over its own
	 * entry: a click there would choose something in the submenu.
	 */
	function placeSubmenu(entryId: string) {
		return (submenuElement: HTMLElement) => {
			const origin = submenuElement.parentElement?.getBoundingClientRect();
			const anchor = submenuParentOf(entryId)?.getBoundingClientRect();
			if (!origin || !anchor) return;
			const { style } = submenuElement;
			style.maxWidth = '';
			style.maxHeight = '';
			const rightEnd = viewport.width - MARGIN;
			const { width, height } = submenuElement.getBoundingClientRect();
			let left = anchor.right;
			if (left + width > rightEnd) left = anchor.left - width;
			let top = Math.max(
				MARGIN,
				Math.min(anchor.top - MENU_PADDING, viewport.height - MARGIN - height)
			);
			if (left < MARGIN) ({ left, top } = placeOverMenu(submenuElement, anchor));
			style.left = `${left - origin.left}px`;
			style.top = `${top - origin.top}px`;
		};
	}

	/** Below the entry, or above it when it fits only there or has more room there. */
	function placeOverMenu(submenuElement: HTMLElement, entry: DOMRect) {
		const { style } = submenuElement;
		const rightEnd = viewport.width - MARGIN;
		const roomOnRight = rightEnd - (entry.left + FREE_MENU_WIDTH);
		const roomOnLeft = entry.right - FREE_MENU_WIDTH - MARGIN;
		style.maxWidth = `${Math.max(roomOnRight, roomOnLeft)}px`;

		const roomBelow = viewport.height - MARGIN - entry.bottom;
		const roomAbove = entry.top - MARGIN;
		const opensBelow =
			submenuElement.getBoundingClientRect().height <= roomBelow || roomBelow >= roomAbove;
		style.maxHeight = `${opensBelow ? roomBelow : roomAbove}px`;

		const { width, height } = submenuElement.getBoundingClientRect();
		return {
			left: roomOnRight > roomOnLeft ? rightEnd - width : MARGIN,
			top: opensBelow ? entry.bottom : entry.top - height
		};
	}

	const MENU_CLASS =
		'z-40 max-h-[calc(100vh-3rem)] w-max max-w-[calc(100vw-1rem)] min-w-56 overflow-y-auto rounded border border-primary-700 bg-primary-900 py-1 shadow-xl';
</script>

{#snippet leaf(entry: MenuEntry, testId: string, inSubmenu: boolean)}
	{#if entry.apart}
		<div role="separator" class="my-1 h-px bg-primary-800"></div>
	{/if}
	{#if entry.kind === 'info'}
		<div
			role="menuitem"
			aria-disabled="true"
			data-testid={testId}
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
			disabled={entry.disabled}
			tabindex="-1"
			data-testid={testId}
			class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-xs wrap-anywhere text-primary-100 hover:bg-primary-800 focus:bg-primary-800 focus:outline-none disabled:text-primary-500 disabled:hover:bg-transparent"
			onclick={() => choose(entry)}
			onpointerenter={inSubmenu ? undefined : hoverEntryWithoutSubmenu}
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
			{:else if entry.icon}
				<FontAwesomeIcon icon={entry.icon} class="size-3 shrink-0" />
			{/if}
			{entry.label}
		</button>
	{/if}
{/snippet}

<svelte:window
	onkeydown={handleWindowKeydown}
	onmousedown={handleWindowMousedown}
	onblur={close}
	onresize={() => (viewport = measureViewport())}
/>

<div
	bind:this={barElement}
	role="menubar"
	tabindex="-1"
	aria-label={m.menu_bar()}
	inert={dialogOpen}
	class="relative flex shrink-0 items-center gap-1 border-b border-primary-800 px-2 py-0.5 focus:outline-none"
	onkeydown={handleKeydown}
	onfocusin={handleFocusin}
	onfocusout={handleFocusout}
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
				aria-controls={openId === menu.id ? domId(menu.id) : undefined}
				tabindex={menu.id === tabStopId ? 0 : -1}
				class="rounded px-2 py-1 text-xs text-primary-200 hover:bg-primary-800 hover:text-primary-50 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none aria-expanded:bg-primary-800 aria-expanded:text-primary-50"
				onclick={() => (openId === menu.id ? close() : open(menu.id, 'first'))}
				onpointerenter={(event) => hover(event, menu.id)}
			>
				{menu.label}
			</button>
			{#if openId === menu.id}
				<div
					id={domId(menu.id)}
					role="menu"
					tabindex="-1"
					aria-label={menu.label}
					data-level="root"
					class="absolute top-full left-0 {MENU_CLASS}"
					{@attach keepInView}
				>
					{#each menu.entries as entry (entry.id)}
						{#if entry.entries}
							{#if entry.apart}
								<div role="separator" class="my-1 h-px bg-primary-800"></div>
							{/if}
							<button
								type="button"
								role="menuitem"
								aria-haspopup="menu"
								aria-expanded={openSubmenuId === entry.id}
								aria-controls={openSubmenuId === entry.id ? domId(menu.id, entry.id) : undefined}
								disabled={entry.disabled}
								tabindex="-1"
								data-submenu-parent={entry.id}
								data-testid="menu-{menu.id}-{entry.id}"
								class="flex w-full items-center justify-between gap-4 px-3 py-1.5 text-left text-xs text-primary-100 hover:bg-primary-800 focus:bg-primary-800 focus:outline-none disabled:text-primary-500 disabled:hover:bg-transparent aria-expanded:bg-primary-800"
								onclick={() => openSubmenuOf(entry, true)}
								onpointerenter={(event) => hoverSubmenuParent(event, entry)}
							>
								{entry.label}
								<svg viewBox="0 0 16 16" class="size-3 shrink-0" aria-hidden="true">
									<path d="M6 3l5 5-5 5" fill="none" stroke="currentColor" stroke-width="2" />
								</svg>
							</button>
						{:else}
							{@render leaf(entry, `menu-${menu.id}-${entry.id}`, false)}
						{/if}
					{/each}
				</div>
				{#each menu.entries as entry (entry.id)}
					{#if entry.entries && openSubmenuId === entry.id}
						<div
							id={domId(menu.id, entry.id)}
							role="menu"
							tabindex="-1"
							aria-label={entry.label}
							data-level="sub"
							class="absolute {MENU_CLASS}"
							{@attach placeSubmenu(entry.id)}
						>
							<div role="group" aria-label={entry.label}>
								{#each entry.entries.filter((subEntry) => subEntry.kind === 'radio') as subEntry (subEntry.id)}
									{@render leaf(subEntry, `menu-${menu.id}-${entry.id}-${subEntry.id}`, true)}
								{/each}
							</div>
							{#each entry.entries.filter((subEntry) => subEntry.kind !== 'radio') as subEntry (subEntry.id)}
								{@render leaf(subEntry, `menu-${menu.id}-${entry.id}-${subEntry.id}`, true)}
							{/each}
						</div>
					{/if}
				{/each}
			{/if}
		</div>
	{/each}
</div>
