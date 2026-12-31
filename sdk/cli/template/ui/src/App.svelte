<script lang="ts">
	import { followState, type HostApi } from '@streamline/components';
	import { onMount } from 'svelte';

	const COUNTER = 'com.example:my-plugin-counter@1';

	/** What the logic shows, as `record fields` of the WIT file has it. */
	interface Counter {
		count: number;
	}

	const { hostApi }: { hostApi: HostApi } = $props();

	let count = $state(0);

	onMount(() =>
		followState(hostApi, COUNTER, (counters: ReadonlyMap<string, Partial<Counter>>) => {
			// Another window of the plugin has a counter of its own.
			count = counters.get(hostApi.instanceId)?.count ?? 0;
		})
	);

	async function add() {
		try {
			await hostApi.rpc(hostApi.instanceId, COUNTER, 'add');
		} catch (err) {
			console.error('the logic refuses a command', err);
			hostApi.showToast({ kind: 'error', text: hostApi.text('failed') });
		}
	}
</script>

<main class="flex h-screen flex-col items-center justify-center gap-4 p-4">
	<p class="text-xl">{hostApi.text('count', { count })}</p>
	<button
		type="button"
		class="rounded bg-secondary-700 px-4 py-1.5 text-primary-50 hover:bg-secondary-600"
		onclick={add}
	>
		{hostApi.text('add')}
	</button>
</main>
