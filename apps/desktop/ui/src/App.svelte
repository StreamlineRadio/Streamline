<script lang="ts">
	import { commands } from './lib/bindings';

	const version = commands.appVersion();
</script>

<div class="flex h-screen w-screen flex-col overflow-hidden bg-primary-950 text-primary-100">
	<main class="flex-1 p-4">
		<h1 class="text-lg font-semibold">Streamline</h1>
		{#await version then value}
			<p class="text-sm text-primary-400">Version {value}</p>
		{/await}
	</main>
</div>
