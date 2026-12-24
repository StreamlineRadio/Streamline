<script lang="ts">
	let { onpress }: { onpress: () => void } = $props();
</script>

<!-- A press here would otherwise take the focus out of the dialog. -->
<div
	role="presentation"
	class="absolute inset-0 z-40 rounded-lg bg-black/70"
	data-dimmed
	onmousedown={(event) => {
		event.preventDefault();
		onpress();
	}}
></div>
