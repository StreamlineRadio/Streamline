<script lang="ts">
	import { onMount } from 'svelte';
	import { HostStore } from './lib/store.svelte';
	import ModuleWindow from './modules/ModuleWindow.svelte';

	let { windowId, moduleId }: { windowId: string; moduleId: string } = $props();

	const store = new HostStore();

	onMount(() => store.stayConnected());
</script>

<main class="relative h-screen w-screen overflow-clip bg-primary-900 text-primary-100">
	<ModuleWindow {windowId} {moduleId} {store} />
</main>
