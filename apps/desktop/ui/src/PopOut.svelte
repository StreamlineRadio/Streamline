<script lang="ts">
	import ModuleFrame from './modules/ModuleFrame.svelte';

	let { moduleId }: { moduleId: string } = $props();
</script>

<main class="relative h-screen w-screen overflow-clip bg-primary-900 text-primary-100">
	<ModuleFrame {moduleId} />
</main>
