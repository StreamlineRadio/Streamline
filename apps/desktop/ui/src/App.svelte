<script lang="ts">
	import { StatusBar } from '@streamline/components';
	import { onMount } from 'svelte';
	import { commands, type OpenDialog } from './lib/bindings';
	import DialogHost from './lib/DialogHost.svelte';
	import { HostStore } from './lib/store.svelte';
	import DeckWindow from './modules/DeckWindow.svelte';
	import LibraryWindow from './modules/LibraryWindow.svelte';
	import { m } from './paraglide/messages.js';
	import WindowManager from './windows/WindowManager.svelte';

	const store = new HostStore();
	const openDialogs = $derived(
		(store.state('host', 'streamline:dialogs@1')?.open ?? []) as OpenDialog[]
	);

	const snapWindows = $derived(
		store.state('host', 'streamline:settings@1')?.['ui.snapWindows'] !== false
	);

	onMount(() => {
		store.connect().catch((err) => console.warn('cannot reach the host store', err));
	});

	function setSnapWindows(snapSwitch: HTMLInputElement) {
		commands.settingsSet('ui.snapWindows', snapSwitch.checked).catch((err) => {
			console.warn('cannot save the snap setting', err);
			snapSwitch.checked = snapWindows;
		});
	}

	let version = $state('');
	// Without Tauri (plain vite) there is no IPC: the status bar then shows no version.
	commands
		.appVersion()
		.then((value) => (version = value))
		.catch(() => {});
</script>

<div class="flex h-screen w-screen flex-col overflow-hidden bg-primary-950 text-primary-100">
	<header class="flex items-center justify-between px-4 py-2">
		<h1 class="text-lg font-semibold" translate="no">Streamline</h1>
		<label class="flex cursor-pointer items-center gap-2 text-xs text-primary-200">
			<input
				type="checkbox"
				role="switch"
				class="peer sr-only"
				checked={snapWindows}
				onchange={(event) => setSnapWindows(event.currentTarget)}
			/>
			<span
				class="relative h-4 w-7 rounded-full bg-primary-400 transition-colors peer-checked:bg-secondary-600 peer-focus-visible:ring-2 peer-focus-visible:ring-secondary-300 after:absolute after:top-0.5 after:left-0.5 after:size-3 after:rounded-full after:bg-primary-950 after:transition-transform peer-checked:after:translate-x-3 peer-checked:after:bg-primary-50"
				aria-hidden="true"
			></span>
			{m.snap_windows()}
		</label>
	</header>
	<main class="relative isolate flex-1">
		<WindowManager {snapWindows}>
			{#snippet content(moduleInstance)}
				{#if moduleInstance.moduleId === 'deck'}
					<DeckWindow {store} />
				{:else if moduleInstance.moduleId === 'library'}
					<LibraryWindow {store} />
				{/if}
			{/snippet}
		</WindowManager>
	</main>
	<StatusBar {version} />
</div>
<DialogHost dialogs={openDialogs} />
