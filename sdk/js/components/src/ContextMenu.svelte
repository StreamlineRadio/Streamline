<script lang="ts" module>
	import type { IconDefinition } from '@fortawesome/fontawesome-svg-core';

	export interface MenuItem {
		label: string;
		/** Shows before the label. Screen readers skip it. */
		icon?: IconDefinition;
		/** What the item does. The menu closes after it. */
		onselect?: () => void;
		/** Makes the item open a submenu, which it holds. */
		items?: MenuItem[];
		/** The item shows but does nothing. */
		disabled?: boolean;
		/** The item takes something away, so it looks like it. */
		destructive?: boolean;
		/** Draws a line above the item. */
		separator?: boolean;
	}
</script>

<script lang="ts">
	import { onDestroy } from 'svelte';
	import MenuList from './MenuList.svelte';

	interface Props {
		items: MenuItem[];
		/** What the menu is for, which screen readers read out. */
		label: string;
		/** Where the menu opens, in pixels of the window. It moves up or left to stay in view. */
		x: number;
		y: number;
		/**
		 * Where the menu ends when it has no room below `y`, such as the top of the button that opens
		 * it. The menu doesn't cover that button then.
		 */
		yAbove?: number;
		/** The user chose an item or left the menu. */
		onClose: () => void;
	}

	const { items, label, x, y, yAbove, onClose }: Props = $props();

	let root = $state<HTMLElement>();
	const opener = document.activeElement;
	/** The focus went elsewhere, or is about to, so the opener must not take it back. */
	let losesFocus = false;

	onDestroy(() => {
		if (!losesFocus && opener instanceof HTMLElement && opener.isConnected) opener.focus();
	});

	function closeOnPressOutside(event: PointerEvent) {
		if (!root || !(event.target instanceof Node) || root.contains(event.target)) return;
		losesFocus = true;
		onClose();
	}

	// A dialog that opens takes the focus, and the menu would stay in front of it.
	function closeWhenFocusLeaves({ relatedTarget }: FocusEvent) {
		if (!(relatedTarget instanceof Node) || root?.contains(relatedTarget)) return;
		losesFocus = true;
		onClose();
	}
</script>

<svelte:window onpointerdown={closeOnPressOutside} onblur={onClose} onresize={onClose} />

<div bind:this={root} class="contents" onfocusout={closeWhenFocusLeaves}>
	<MenuList {items} {label} {x} {y} {yAbove} {onClose} focusFirst />
</div>
