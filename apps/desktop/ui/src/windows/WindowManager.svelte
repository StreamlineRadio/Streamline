<script lang="ts">
	import type { ShowToast } from '@streamline/components';
	import { onMount, type Snippet } from 'svelte';
	import type { ModuleInstance } from '../lib/bindings';
	import { windowTitle } from '../modules/window-title';
	import { interactWindow } from './interact-window';
	import ModuleToasts from './ModuleToasts.svelte';
	import { WindowModel } from './window-model.svelte';
	import { WindowToasts } from './window-toasts.svelte';

	let {
		content,
		snapWindows = true
	}: {
		/**
		 * What a window shows. The second value says whether it is the window in focus, the third
		 * is how its module shows a toast in it.
		 */
		content?: Snippet<[ModuleInstance, boolean, ShowToast]>;
		snapWindows?: boolean;
	} = $props();

	const model = new WindowModel();
	const windowToasts = new WindowToasts();

	/** The toasts of a window go with it. */
	const forgetToastsWhenGone = (windowId: string) => () => () => windowToasts.forget(windowId);

	export function bringWindowsIntoView() {
		model.bringIntoView();
	}

	/** The window the user works in. None when that is another part of the app, such as the header. */
	let focusedId = $state<string>();

	// A press on a plain part of a window takes the focus from the page, so the pointer counts too.
	// Nothing happens when the app itself loses the focus: the window stays the one in focus, as it
	// does behind a dialog.
	function followFocus({ target }: Event) {
		if (!(target instanceof Element)) return;
		const windowId = target.closest<HTMLElement>('[data-window-id]')?.dataset.windowId;
		if (windowId || !target.closest('[data-modal]')) focusedId = windowId;
	}

	// Without Tauri (plain vite) there is no IPC: the workspace then stays empty.
	onMount(() => {
		model.load().catch((err) => console.warn('cannot load the layout', err));
	});
</script>

<svelte:window onpointerdowncapture={followFocus} onfocusincapture={followFocus} />

<!-- Not `overflow-hidden`: that still scrolls to a focused control, so all windows seem to move. -->
<div
	class="absolute inset-0 overflow-clip"
	bind:clientWidth={model.viewport.width}
	bind:clientHeight={model.viewport.height}
>
	{#each model.windows as moduleWindow (moduleWindow.id)}
		{@const rect = model.rectOf(moduleWindow)}
		{@const showToast = windowToasts.showIn(moduleWindow.id)}
		{@const title = windowTitle(moduleWindow)}
		<section
			class="absolute flex flex-col overflow-hidden rounded-lg border border-primary-700 bg-primary-900 shadow-xl data-in-focus:border-secondary-600"
			style:left="{rect.x}px"
			style:top="{rect.y}px"
			style:width="{rect.width}px"
			style:height="{rect.height}px"
			style:z-index={moduleWindow.zIndex}
			aria-label={title}
			data-window-id={moduleWindow.id}
			data-in-focus={moduleWindow.id === focusedId ? '' : undefined}
			onpointerdowncapture={() => model.bringToFront(moduleWindow.id)}
			onfocusin={() => model.bringToFront(moduleWindow.id)}
			{@attach interactWindow({
				onMove: (dx, dy, bypassSnap) =>
					model.moveBy(moduleWindow.id, dx, dy, snapWindows && !bypassSnap),
				onResize: (delta, edges, bypassSnap) =>
					model.resizeBy(moduleWindow.id, delta, snapWindows && !bypassSnap ? edges : undefined),
				onEnd: () => model.endGesture(moduleWindow.id)
			})}
			{@attach forgetToastsWhenGone(moduleWindow.id)}
		>
			<div
				class="truncate bg-primary-800 px-3 py-2 text-xs font-medium text-primary-100"
				data-drag-handle
			>
				{title}
			</div>
			<div class="relative min-h-0 flex-1 overflow-hidden">
				{@render content?.(moduleWindow, moduleWindow.id === focusedId, showToast)}
				<ModuleToasts
					toasts={windowToasts.in(moduleWindow.id)}
					onclose={(toastId) => windowToasts.close(moduleWindow.id, toastId)}
				/>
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
