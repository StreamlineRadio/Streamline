<script lang="ts">
	import { StatusBar } from '@streamline/components';
	import { onMount } from 'svelte';
	import AudioHostSetting from './lib/AudioHostSetting.svelte';
	import { commands, type AudioHost, type OpenDialog } from './lib/bindings';
	import DialogHost from './lib/DialogHost.svelte';
	import { HostStore } from './lib/store.svelte';
	import WindowManager from './windows/WindowManager.svelte';

	const store = new HostStore();
	const openDialogs = $derived(
		(store.state('host', 'streamline:dialogs@1')?.open ?? []) as OpenDialog[]
	);
	const audioHost = $derived(
		(store.state('host', 'streamline:settings@1')?.['audio.host'] ?? 'auto') as AudioHost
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
	<!-- Until the Settings window (SHL-06) has an Audio section. Above main, where the module
	windows can't cover it. -->
	<header class="flex justify-end">
		<AudioHostSetting current={audioHost} />
	</header>
	<main class="relative isolate flex-1 p-4">
		<h1 class="text-lg font-semibold" translate="no">Streamline</h1>
		<WindowManager />
	</main>
	<StatusBar {version} />
</div>
<DialogHost dialogs={openDialogs} />
