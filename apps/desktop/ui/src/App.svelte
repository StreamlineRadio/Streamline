<script lang="ts">
	import { Encoders, EncodersState } from '@streamline/module-encoders';
	import { onDestroy, onMount } from 'svelte';
	import logo from './assets/logo.svg';
	import {
		commands,
		type AudioHost,
		type ModuleInstance,
		type OpenDialog,
		type OpenToast
	} from './lib/bindings';
	import DialogHost from './lib/DialogHost.svelte';
	import HostMenuBar from './lib/HostMenuBar.svelte';
	import HostStatusBar from './lib/HostStatusBar.svelte';
	import { HostStore } from './lib/store.svelte';
	import { ENCODERS_MODULE_ID, encodersHost } from './modules/encoders-host';
	import ToastHost from './lib/ToastHost.svelte';
	import DeckWindow from './modules/DeckWindow.svelte';
	import LocalOutputWindow, { LOCAL_OUTPUT_MODULE_ID } from './modules/LocalOutputWindow.svelte';
	import { LocalOutputWindows } from './modules/local-output-windows.svelte';
	import LibraryWindow from './modules/LibraryWindow.svelte';
	import { m } from './paraglide/messages.js';
	import WindowManager from './windows/WindowManager.svelte';
	import type { WindowSettings } from './windows/window-settings';

	let windowManager = $state<WindowManager>();
	const store = new HostStore();
	// One of each, so that every window of the module shows the same.
	const encodersState = new EncodersState(encodersHost(store));
	const localOutputWindows = new LocalOutputWindows(store);
	onDestroy(() => localOutputWindows.destroy());
	const openDialogs = $derived(
		(store.state('host', 'streamline:dialogs@1')?.open ?? []) as OpenDialog[]
	);
	const audioHost = $derived(
		(store.state('host', 'streamline:settings@1')?.['audio.host'] ?? 'auto') as AudioHost
	);

	const openToasts = $derived(
		(store.state('host', 'streamline:toasts@1')?.open ?? []) as OpenToast[]
	);
	const snapWindows = $derived(
		store.state('host', 'streamline:settings@1')?.['ui.snapWindows'] !== false
	);
	const askBeforeRemovingFromFolder = $derived(
		store.state('host', 'streamline:settings@1')?.['library.askBeforeRemovingFromFolder'] !== false
	);
	const checkAllMediaAtStart = $derived(
		store.state('host', 'streamline:settings@1')?.['library.checkAllMediaAtStart'] === true
	);

	/** The Library is a singleton: its windows share one set of settings, which the app keeps. */
	function windowSettings({ moduleId }: ModuleInstance): WindowSettings | undefined {
		if (moduleId !== 'library') return undefined;
		return {
			singleton: true,
			settings: [
				{
					key: 'library.askBeforeRemovingFromFolder',
					label: m.library_ask_before_removing_from_folder(),
					value: askBeforeRemovingFromFolder
				},
				{
					key: 'library.checkAllMediaAtStart',
					label: m.library_check_all_media_at_start(),
					value: checkAllMediaAtStart
				}
			]
		};
	}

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

<!-- Clipped like the workspace: with `overflow-hidden`, focus scrolls to a part that sticks out. -->
<div class="flex h-screen w-screen flex-col overflow-clip bg-primary-950 text-primary-100">
	<h1 class="sr-only" translate="no">Streamline</h1>
	<HostMenuBar
		{audioHost}
		{snapWindows}
		{version}
		onbringwindowsintoview={() => windowManager?.bringWindowsIntoView()}
	/>
	<main class="[container-type:size] relative isolate flex-1">
		<img
			src={logo}
			alt=""
			aria-hidden="true"
			draggable="false"
			data-testid="background-logo"
			class="pointer-events-none absolute top-1/2 left-1/2 -z-10 size-[50cqmin] -translate-x-1/2 -translate-y-1/2 opacity-10 brightness-0 invert"
		/>
		<WindowManager bind:this={windowManager} {snapWindows} {windowSettings}>
			{#snippet content(moduleWindow, inFocus, showToast, saves)}
				{#if moduleWindow.moduleId === ENCODERS_MODULE_ID}
					<Encoders {encodersState} {showToast} />
				{:else if moduleWindow.moduleId === 'deck'}
					<DeckWindow deckId={moduleWindow.id} {store} {inFocus} {showToast} />
				{:else if moduleWindow.moduleId === LOCAL_OUTPUT_MODULE_ID}
					<LocalOutputWindow windows={localOutputWindows} />
				{:else if moduleWindow.moduleId === 'library'}
					<LibraryWindow {store} {moduleWindow} {inFocus} {saves} />
				{/if}
			{/snippet}
		</WindowManager>
	</main>
	<HostStatusBar {store} {version} />
</div>
<DialogHost dialogs={openDialogs} />
<ToastHost toasts={openToasts} />
