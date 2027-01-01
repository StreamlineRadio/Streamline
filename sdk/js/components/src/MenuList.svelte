<script lang="ts">
	import { untrack } from 'svelte';
	import { faCheck, faChevronRight } from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import type { MenuItem } from './ContextMenu.svelte';
	import MenuList from './MenuList.svelte';

	interface Props {
		items: MenuItem[];
		label: string;
		/** Where a menu opens. A submenu opens beside the item it belongs to instead. */
		x?: number;
		y?: number;
		anchor?: DOMRect;
		/** Closes the whole menu. */
		onClose: () => void;
		/** Closes this submenu only. The first menu has none. */
		onBack?: () => void;
		/** Puts the focus on the first item that can be used. */
		focusFirst?: boolean;
	}

	const {
		items,
		label,
		x = 0,
		y = 0,
		anchor,
		onClose,
		onBack,
		focusFirst = false
	}: Props = $props();

	/** How close to the edge of the window a menu may come. */
	const MARGIN = 4;

	let list = $state<HTMLElement>();
	let submenuRoot = $state<HTMLElement>();
	let left = $state(untrack(() => (anchor ? anchor.right : x)));
	let top = $state(untrack(() => (anchor ? anchor.top : y)));
	let opened = $state<{ index: number; anchor: DOMRect; focusIt: boolean }>();

	const usableButtons = () =>
		Array.from(list?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? []);

	function open(element: HTMLElement) {
		// The top layer of the browser is in front of every dialog. An old webview does not have it.
		if (element.showPopover) {
			element.setAttribute('popover', 'manual');
			element.showPopover();
		}
		const { width, height } = element.getBoundingClientRect();
		if (left + width > window.innerWidth - MARGIN) {
			left =
				anchor && anchor.left - width >= MARGIN
					? anchor.left - width
					: Math.max(MARGIN, window.innerWidth - width - MARGIN);
		}
		if (top + height > window.innerHeight - MARGIN) {
			top = Math.max(MARGIN, window.innerHeight - height - MARGIN);
		}
		if (focusFirst) usableButtons()[0]?.focus();
	}

	function openSubmenu(button: HTMLButtonElement, index: number, focusIt: boolean) {
		opened = { index, anchor: button.getBoundingClientRect(), focusIt };
	}

	function closeSubmenu() {
		const index = opened?.index;
		opened = undefined;
		if (index !== undefined) list?.querySelectorAll<HTMLButtonElement>('button')[index]?.focus();
	}

	function choose(item: MenuItem, button: HTMLButtonElement, index: number) {
		if (item.disabled) return;
		if (item.items) {
			openSubmenu(button, index, true);
			return;
		}
		item.onselect?.();
		onClose();
	}

	function hover(item: MenuItem, button: HTMLButtonElement, index: number) {
		// Without this the focus would go with the submenu, and the menu would get no more keys.
		if (opened?.index !== index && submenuRoot?.contains(document.activeElement)) closeSubmenu();
		if (item.items && !item.disabled) openSubmenu(button, index, false);
		else opened = undefined;
	}

	function handleKeydown(event: KeyboardEvent) {
		if (event.defaultPrevented) return;
		const button = (event.target as HTMLElement).closest('button');
		const index = button ? Array.from(list?.querySelectorAll('button') ?? []).indexOf(button) : -1;
		const item = items[index];
		const usable = usableButtons();
		const position = button ? usable.indexOf(button) : -1;
		// WebKitGTK names Shift+Tab `Unidentified`.
		switch (event.code === 'Tab' ? 'Tab' : event.key) {
			case 'ArrowDown':
				usable[(position + 1) % usable.length]?.focus();
				break;
			case 'ArrowUp':
				usable[(position - 1 + usable.length) % usable.length]?.focus();
				break;
			case 'Home':
				usable[0]?.focus();
				break;
			case 'End':
				usable.at(-1)?.focus();
				break;
			case 'ArrowRight':
				if (!button || !item?.items || item.disabled) return;
				openSubmenu(button, index, true);
				break;
			case 'ArrowLeft':
				if (!onBack) return;
				onBack();
				break;
			case 'Escape':
				(onBack ?? onClose)();
				break;
			case 'Tab':
				onClose();
				break;
			case 'Enter':
			case ' ':
				if (event.repeat || !button || !item) break;
				choose(item, button, index);
				break;
			default:
				return;
		}
		event.preventDefault();
	}
</script>

<ul
	bind:this={list}
	role="menu"
	aria-label={label}
	tabindex="-1"
	class="fixed inset-auto z-40 m-0 max-h-[calc(100vh-8px)] min-w-44 overflow-y-auto rounded border border-primary-700 bg-primary-900 py-1 text-sm text-primary-100 shadow-xl"
	style:left="{left}px"
	style:top="{top}px"
	onkeydown={handleKeydown}
	{@attach open}
>
	{#each items as item, index (index)}
		{#if item.separator}
			<li role="separator" class="my-1 h-px bg-primary-700"></li>
		{/if}
		<li role="none">
			<button
				type="button"
				role={item.checked === undefined ? 'menuitem' : 'menuitemcheckbox'}
				aria-checked={item.checked}
				tabindex="-1"
				disabled={item.disabled}
				aria-haspopup={item.items ? 'menu' : undefined}
				aria-expanded={item.items ? opened?.index === index : undefined}
				class={[
					'flex w-full items-center justify-between gap-4 px-3 py-1.5 text-left hover:bg-primary-700 focus:bg-primary-700 focus:outline-none disabled:cursor-no-drop disabled:opacity-40 disabled:hover:bg-transparent',
					item.destructive && 'text-danger-300'
				]}
				onclick={(event) => choose(item, event.currentTarget, index)}
				onpointerenter={(event) => hover(item, event.currentTarget, index)}
			>
				<span class="flex min-w-0 items-center gap-2">
					{#if item.icon}
						<FontAwesomeIcon icon={item.icon} class="shrink-0 text-xs" />
					{/if}
					<span class="truncate">{item.label}</span>
				</span>
				{#if item.items}
					<span class="shrink-0 text-xs text-primary-300">
						<FontAwesomeIcon icon={faChevronRight} />
					</span>
				{:else if item.checked !== undefined}
					<!-- Also takes its room when it is off, so the menu is as wide either way. -->
					<span class={['shrink-0 text-xs text-secondary-300', !item.checked && 'invisible']}>
						<FontAwesomeIcon icon={faCheck} />
					</span>
				{/if}
			</button>
		</li>
	{/each}
</ul>

{#if opened}
	{@const submenu = items[opened.index]}
	{#if submenu?.items}
		<div bind:this={submenuRoot} class="contents">
			<!-- A menu works out its place once, when it opens. -->
			{#key opened.index}
				<MenuList
					items={submenu.items}
					label={submenu.label}
					anchor={opened.anchor}
					{onClose}
					onBack={closeSubmenu}
					focusFirst={opened.focusIt}
				/>
			{/key}
		</div>
	{/if}
{/if}
