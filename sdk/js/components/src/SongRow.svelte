<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** The tooltip, such as the path of the file. */
		title?: string;
		/** Whether the row is selected. Leave it out for a list that can't select. */
		selected?: boolean;
		/** Whether the list is in focus. When it is not, a selected row looks quieter. */
		inFocus?: boolean;
		/** The user double-clicked the row, or pressed Enter on it. */
		onactivate: () => void;
		/** The user clicked the row. The event says which of Ctrl, Shift and Meta are held. */
		onselect?: (event: MouseEvent) => void;
		/**
		 * The user asked for the menu of the row, by a right click or with the menu key. It says
		 * where to open the menu, in pixels of the window.
		 */
		onmenu?: (at: { x: number; y: number }) => void;
		/** What the list shows of the song. */
		children: Snippet;
	}

	const {
		title,
		selected,
		inFocus = true,
		onactivate,
		onselect,
		onmenu,
		children
	}: Props = $props();

	function handleKeydown(event: KeyboardEvent & { currentTarget: HTMLButtonElement }) {
		if (event.key === 'Enter' && !event.repeat) {
			onactivate();
		} else if (event.key === 'ContextMenu' || (event.key === 'F10' && event.shiftKey)) {
			if (!onmenu) return;
			event.preventDefault();
			const { left, bottom } = event.currentTarget.getBoundingClientRect();
			onmenu({ x: left + 8, y: bottom });
		}
	}

	function handleContextmenu(event: MouseEvent) {
		if (!onmenu) return;
		event.preventDefault();
		onmenu({ x: event.clientX, y: event.clientY });
	}
</script>

<button
	type="button"
	data-song-row
	{title}
	aria-pressed={selected}
	onclick={onselect}
	ondblclick={onactivate}
	onkeydown={handleKeydown}
	oncontextmenu={handleContextmenu}
	class={[
		'flex w-full min-w-0 items-center gap-2 rounded px-2 py-1 text-left text-primary-100 focus-visible:ring-1 focus-visible:ring-secondary-400 focus-visible:outline-none focus-visible:ring-inset',
		!selected && 'hover:bg-primary-800 focus-visible:bg-primary-800',
		selected &&
			inFocus &&
			'bg-primary-700 ring-1 ring-secondary-600 ring-inset hover:bg-primary-600',
		selected &&
			!inFocus &&
			'bg-primary-900 ring-1 ring-primary-400/70 ring-inset hover:bg-primary-800'
	]}
>
	{@render children()}
</button>
