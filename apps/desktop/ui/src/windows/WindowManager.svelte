<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import type { ModuleInstance } from '../lib/bindings';
	import { interactWindow } from './interact-window';
	import { WindowModel } from './window-model.svelte';

	let { content }: { content?: Snippet<[ModuleInstance]> } = $props();

	const model = new WindowModel();

	// Without Tauri (plain vite) there is no IPC: the workspace then stays empty.
	onMount(() => {
		model.load().catch((err) => console.warn('cannot load the layout', err));
	});
</script>

<div
	class="absolute inset-0 overflow-hidden"
	bind:clientWidth={model.viewport.width}
	bind:clientHeight={model.viewport.height}
>
	{#each model.windows as moduleWindow (moduleWindow.id)}
		{@const rect = model.rectOf(moduleWindow)}
		<section
			class="absolute flex flex-col overflow-hidden rounded-lg border border-primary-700 bg-primary-900 shadow-xl data-front:border-secondary-600"
			style:left="{rect.x}px"
			style:top="{rect.y}px"
			style:width="{rect.width}px"
			style:height="{rect.height}px"
			style:z-index={moduleWindow.zIndex}
			aria-label={moduleWindow.title}
			data-front={moduleWindow.id === model.frontId ? '' : undefined}
			onpointerdowncapture={() => model.bringToFront(moduleWindow.id)}
			onfocusin={() => model.bringToFront(moduleWindow.id)}
			{@attach interactWindow({
				onMove: (dx, dy) => model.moveBy(moduleWindow.id, dx, dy),
				onResize: (delta) => model.resizeBy(moduleWindow.id, delta),
				onEnd: () => model.saveGeometry(moduleWindow.id)
			})}
		>
			<div
				class="cursor-move truncate bg-primary-800 px-3 py-2 text-xs font-medium text-primary-100"
				data-drag-handle
			>
				{moduleWindow.title}
			</div>
			<div class="min-h-0 flex-1 overflow-hidden">
				{@render content?.(moduleWindow)}
			</div>
		</section>
	{/each}
</div>
