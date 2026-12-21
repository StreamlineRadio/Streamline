<script lang="ts">
	import { m } from './paraglide/messages.js';

	interface Props {
		active: boolean;
	}
	const { active }: Props = $props();

	const onAirLabel = m.on_air_indicator_on_air();
	const offAirLabel = m.on_air_indicator_off_air();
	const longerLabel = onAirLabel.length > offAirLabel.length ? onAirLabel : offAirLabel;
</script>

<div role="status" class="flex items-center gap-1.5">
	<div
		aria-hidden="true"
		class={[
			'h-2.5 w-2.5 rounded-full',
			active ? 'animate-pulse bg-danger-500 motion-reduce:animate-none' : 'bg-primary-700'
		]}
	></div>
	<!-- The hidden copy of the longer label keeps the room for it, bold, so nothing next to it moves. -->
	<span
		data-slot="on-air-label"
		data-widest={longerLabel}
		class={[
			'inline-block before:invisible before:block before:h-0 before:overflow-hidden before:font-bold before:content-[attr(data-widest)]',
			active && 'font-bold text-danger-400'
		]}
	>
		{active ? onAirLabel : offAirLabel}
	</span>
</div>
