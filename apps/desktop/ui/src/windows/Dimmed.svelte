<script lang="ts">
	let {
		inset = 'inset-0',
		onpress
	}: {
		/** `-inset-px` covers the border of what it is in too, which a press would otherwise reach. */
		inset?: 'inset-0' | '-inset-px';
		onpress: () => void;
	} = $props();
</script>

<!-- A press here would otherwise take the focus out of the dialog. -->
<div
	role="presentation"
	class={['absolute z-40 rounded-lg bg-black/70', inset]}
	data-dimmed
	onmousedown={(event) => {
		event.preventDefault();
		onpress();
	}}
></div>
