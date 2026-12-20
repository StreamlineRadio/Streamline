<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import type { ModuleInstance } from '../lib/bindings';
	import { windowTitle } from '../modules/window-title';
	import { interactWindow } from './interact-window';
	import { WindowModel } from './window-model.svelte';

	let {
		content,
		snapWindows = true
	}: { content?: Snippet<[ModuleInstance]>; snapWindows?: boolean } = $props();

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
		{@const title = windowTitle(moduleWindow)}
		<section
			class="absolute flex flex-col overflow-hidden rounded-lg border border-primary-700 bg-primary-900 shadow-xl data-front:border-secondary-600"
			style:left="{rect.x}px"
			style:top="{rect.y}px"
			style:width="{rect.width}px"
			style:height="{rect.height}px"
			style:z-index={moduleWindow.zIndex}
			aria-label={title}
			data-front={moduleWindow.id === model.frontId ? '' : undefined}
			onpointerdowncapture={() => model.bringToFront(moduleWindow.id)}
			onfocusin={() => model.bringToFront(moduleWindow.id)}
			{@attach interactWindow({
				onMove: (dx, dy, bypassSnap) =>
					model.moveBy(moduleWindow.id, dx, dy, snapWindows && !bypassSnap),
				onResize: (delta, edges, bypassSnap) =>
					model.resizeBy(moduleWindow.id, delta, snapWindows && !bypassSnap ? edges : undefined),
				onEnd: () => model.endGesture(moduleWindow.id)
			})}
		>
			<div
				class="truncate bg-primary-800 px-3 py-2 text-xs font-medium text-primary-100"
				data-drag-handle
			>
				{title}
			</div>
			<div class="min-h-0 flex-1 overflow-hidden">
				{@render content?.(moduleWindow)}
			</div>
		</section>
	{/each}
	{#each model.guides as guide (`${guide.orientation}-${guide.position}`)}
		<div
			class={[
				'pointer-events-none absolute bg-secondary-500',
				guide.orientation === 'vertical'
					? 'inset-y-0 w-0.5 -translate-x-1/2'
					: 'inset-x-0 h-0.5 -translate-y-1/2'
			]}
			style:left={guide.orientation === 'vertical' ? `${guide.position}px` : undefined}
			style:top={guide.orientation === 'horizontal' ? `${guide.position}px` : undefined}
			style:z-index={model.windows.length + 1}
			aria-hidden="true"
			data-snap-guide={guide.orientation}
		></div>
	{/each}
</div>
