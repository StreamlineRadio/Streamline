<script lang="ts">
	import type { HostApi } from './host-api.js';

	let {
		hostApi,
		instance,
		interface: interfaceName,
		label
	}: {
		hostApi: HostApi;
		/** The one that it shows the level of, such as a deck. */
		instance: string;
		/** That with the `level`, such as `streamline:deck@1`. */
		interface: string;
		/** The name a screen reader gives it. */
		label: string;
	} = $props();
</script>

<!-- Streamline draws the meter behind the page, so there is nothing in here. -->
<div
	role="img"
	aria-label={label}
	class="size-full"
	{@attach (element) => hostApi.showMeter(element, { instance, interface: interfaceName })}
></div>
