<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** The tooltip, such as the path of the file. */
		title?: string;
		/** The user double-clicked the row, or pressed Enter on it. */
		onactivate: () => void;
		/** What the list shows of the song. */
		children: Snippet;
	}

	const { title, onactivate, children }: Props = $props();

	function activateOnEnter(event: KeyboardEvent) {
		if (event.key === 'Enter' && !event.repeat) onactivate();
	}
</script>

<button
	type="button"
	{title}
	ondblclick={onactivate}
	onkeydown={activateOnEnter}
	class="flex w-full min-w-0 items-center gap-2 rounded px-2 py-1 text-left text-primary-100 hover:bg-primary-800 focus-visible:bg-primary-800 focus-visible:ring-1 focus-visible:ring-secondary-400 focus-visible:outline-none focus-visible:ring-inset"
>
	{@render children()}
</button>
