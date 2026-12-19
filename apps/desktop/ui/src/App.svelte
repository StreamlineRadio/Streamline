<script lang="ts">
	import { StatusBar } from '@streamline/components';
	import { Encoders } from '@streamline/module-encoders';
	import { onMount } from 'svelte';
	import AudioHostSetting from './lib/AudioHostSetting.svelte';
	import {
		commands,
		type AudioHost,
		type ModuleInstance,
		type OpenDialog,
		type OpenToast
	} from './lib/bindings';
	import DialogHost from './lib/DialogHost.svelte';
	import { HostStore } from './lib/store.svelte';
	import { ENCODERS_MODULE_ID, encodersHost } from './modules/encoders-host';
	import ToastHost from './lib/ToastHost.svelte';
	import DeckWindow from './modules/DeckWindow.svelte';
	import LibraryWindow from './modules/LibraryWindow.svelte';
	import { m } from './paraglide/messages.js';
	import WindowManager from './windows/WindowManager.svelte';
	import type { WindowSettings } from './windows/window-settings';

	const store = new HostStore();
	const encoders = encodersHost(store);
	const openDialogs = $derived(
		(store.state('host', 'streamline:dialogs@1')?.open ?? []) as OpenDialog[]
	);
	const onAir = $derived(store.state('host', 'streamline:on-air@1')?.active === true);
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
		<div class="flex items-end gap-6">
			<!-- Until the Settings window (SHL-06) has an Audio section. -->
			<AudioHostSetting current={audioHost} />
			<label class="flex cursor-pointer items-center gap-2 pb-2 text-xs text-primary-200">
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
		</div>
	</header>
	<main class="relative isolate flex-1">
		<WindowManager {snapWindows} {windowSettings}>
			{#snippet content(moduleWindow, saves)}
				{#if moduleWindow.moduleId === ENCODERS_MODULE_ID}
					<Encoders host={encoders} />
				{:else if moduleWindow.moduleId === 'deck'}
					<DeckWindow {store} />
				{:else if moduleWindow.moduleId === 'library'}
					<LibraryWindow {store} {moduleWindow} {saves} />
				{/if}
			{/snippet}
		</WindowManager>
	</main>
	<StatusBar {version} {onAir} />
</div>
<DialogHost dialogs={openDialogs} />
<ToastHost toasts={openToasts} />
