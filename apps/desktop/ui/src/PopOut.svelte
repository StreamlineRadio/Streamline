<script lang="ts">
	import { faCircleExclamation } from '@fortawesome/free-solid-svg-icons';
	import { IconButton } from '@streamline/components';
	import { onMount } from 'svelte';
	import SongDragLabel from './lib/SongDragLabel.svelte';
	import { HostStore } from './lib/store.svelte';
	import { MeterCanvas, setMeterCanvas } from './meters/meter-canvas';
	import ModuleWindow from './modules/ModuleWindow.svelte';
	import { m } from './paraglide/messages.js';
	import ModuleToasts from './windows/ModuleToasts.svelte';
	import { WindowToasts } from './windows/window-toasts.svelte';

	let { windowId, moduleId }: { windowId: string; moduleId: string } = $props();

	const store = new HostStore();
	const windowToasts = new WindowToasts();
	const meterCanvas = setMeterCanvas(new MeterCanvas());
	const foldedToasts = $derived(windowToasts.foldedIn(windowId));

	onMount(() => store.stayConnected());
</script>

<main
	class="relative h-screen w-screen overflow-clip bg-primary-900 text-primary-100"
	data-window-id={windowId}
>
	<canvas class="absolute" aria-hidden="true" {@attach meterCanvas.attach}></canvas>
	<ModuleWindow {windowId} {moduleId} {store} showToast={windowToasts.showIn(windowId)} />
	<ModuleToasts
		toasts={windowToasts.in(windowId)}
		onclose={(toastId) => windowToasts.close(windowId, toastId)}
		onfold={(toastId) => windowToasts.fold(windowId, toastId)}
		onfit={(fits) => windowToasts.setFit(windowId, fits)}
	/>
	{#if foldedToasts > 0}
		<!-- Over the module: the title bar of this window is the one of the system. At the bottom, clear
		of the buttons on the messages. -->
		<div class="absolute right-1 bottom-1 z-40 rounded bg-primary-900">
			<IconButton
				icon={faCircleExclamation}
				title={m.window_problems_show({ count: foldedToasts })}
				size="xs"
				active
				activeVariant="danger"
				onclick={() => windowToasts.unfoldAll(windowId)}
			/>
		</div>
	{/if}
</main>
<SongDragLabel />
