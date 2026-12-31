<script lang="ts">
	/** What a plugin says about itself, in a box of its own, so it can't look like a text of Streamline. */
	let {
		label,
		facts
	}: { label: string; facts: { label: string; value: string | null | undefined }[] } = $props();
</script>

<section aria-label={label} class="shrink-0 rounded border border-primary-700 bg-primary-900 p-3">
	<h2 class="mb-2 text-xs text-primary-300">{label}</h2>
	<dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 select-text">
		{#each facts as { label: factLabel, value } (factLabel)}
			<dt class="text-primary-300">{factLabel}</dt>
			<dd class="h-5 truncate text-primary-100" title={value} translate="no">
				<bdi>{value ?? ''}</bdi>
			</dd>
		{/each}
	</dl>
</section>
