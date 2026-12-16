<script lang="ts">
	import { m } from './paraglide/messages.js';

	interface Props {
		active: boolean;
	}
	const { active }: Props = $props();
</script>

<div role="status" class="flex items-center gap-1.5">
	<div
		aria-hidden="true"
		class={[
			'h-2.5 w-2.5 rounded-full',
			active ? 'animate-pulse bg-danger-500 motion-reduce:animate-none' : 'bg-primary-700'
		]}
	></div>
	<span class:text-danger-400={active} class:font-bold={active}>
		{active ? m.on_air_indicator_on_air() : m.on_air_indicator_off_air()}
	</span>
</div>
