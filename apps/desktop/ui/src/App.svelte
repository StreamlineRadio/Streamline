<script lang="ts">
	import { StatusBar } from '@streamline/components';
	import { Encoders } from '@streamline/module-encoders';
	import { onMount } from 'svelte';
	import { commands, type OpenDialog } from './lib/bindings';
	import DialogHost from './lib/DialogHost.svelte';
	import { HostStore } from './lib/store.svelte';
	import { ENCODERS_MODULE_ID, encodersHost } from './modules/encoders-host';
	import WindowManager from './windows/WindowManager.svelte';

	const store = new HostStore();
	const encoders = encodersHost(store);
	const openDialogs = $derived(
		(store.state('host', 'streamline:dialogs@1')?.open ?? []) as OpenDialog[]
	);

	onMount(() => {
		store.connect().catch((err) => console.warn('cannot reach the host store', err));
	});

	let version = $state('');
	// Without Tauri (plain vite) there is no IPC: the status bar then shows no version.
	commands
		.appVersion()
		.then((value) => (version = value))
		.catch(() => {});
</script>

<div class="flex h-screen w-screen flex-col overflow-hidden bg-primary-950 text-primary-100">
	<main class="relative isolate flex-1 p-4">
		<h1 class="text-lg font-semibold" translate="no">Streamline</h1>
		<WindowManager>
			{#snippet content(moduleWindow)}
				{#if moduleWindow.moduleId === ENCODERS_MODULE_ID}
					<Encoders host={encoders} />
				{/if}
			{/snippet}
		</WindowManager>
	</main>
	<StatusBar {version} />
</div>
<DialogHost dialogs={openDialogs} />
