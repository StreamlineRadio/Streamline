<script lang="ts">
	import { commands } from './lib/bindings';

	const version = commands.appVersion();
</script>

<main>
	<h1>Streamline</h1>
	{#await version then value}
		<p>Version {value}</p>
	{/await}
</main>
