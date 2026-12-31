<script lang="ts">
	import type { HostApi } from '@streamline/components';

	const { hostApi }: { hostApi: HostApi } = $props();

	let count = $state(0);
</script>

<main class="flex h-screen flex-col items-center justify-center gap-4 p-4">
	<p class="text-xl">{hostApi.text('count', { count })}</p>
	<button
		type="button"
		class="rounded bg-secondary-700 px-4 py-1.5 text-primary-50 hover:bg-secondary-600"
		onclick={() => count++}
	>
		{hostApi.text('add')}
	</button>
</main>
