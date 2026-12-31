<script lang="ts">
	import { followState, type HostApi, type NowPlayingSourceState } from '@streamline/components';
	import { onMount } from 'svelte';
	import { heardSong } from './heard';

	const { hostApi }: { hostApi: HostApi } = $props();

	/** By the id of the source, once Streamline has said which ones there are. */
	let sources = $state.raw<ReadonlyMap<string, Partial<NowPlayingSourceState>>>();
	let song = $derived(sources && heardSong(sources));

	onMount(() =>
		followState(hostApi, 'streamline:now-playing-source@1', (states) => (sources = states))
	);
</script>

{#if sources}
	<!-- A line each, whatever is in them, so nothing moves when another song comes. -->
	<main class="flex h-screen flex-col justify-center px-3 text-center">
		<p class={['truncate text-xl', !song && 'text-primary-300']} title={song?.title}>
			{song?.title ?? hostApi.text('nothing')}
		</p>
		<p class="h-5 truncate text-sm text-primary-300" title={song?.artist}>{song?.artist}</p>
	</main>
{/if}
