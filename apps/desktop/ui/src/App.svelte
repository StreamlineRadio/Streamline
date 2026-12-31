<script lang="ts">
	import { DECK_INTERFACE } from '@streamline/module-deck';
	import { Encoders, EncodersState } from '@streamline/module-encoders';
	import { COMPACT_VIEW } from '@streamline/module-library';
	import {
		LOCAL_OUTPUT_INTERFACE,
		outputTitle,
		readLocalOutputState
	} from '@streamline/module-local-output';
	import { onMount } from 'svelte';
	import logo from './assets/logo.svg';
	import {
		commands,
		type AudioHost,
		type ModuleInstance,
		type ModuleMessages as MessagesOfModule,
		type ModuleState,
		type ModuleSwitch_Serialize,
		type OpenDialog,
		type OpenToast
	} from './lib/bindings';
	import { AUDIO_CLOCK_INTERFACE, hasAudioEngine, type ClockDevice } from './lib/audio-clock';
	import DialogHost from './lib/DialogHost.svelte';
	import HostMenuBar from './lib/HostMenuBar.svelte';
	import HostStatusBar from './lib/HostStatusBar.svelte';
	import { HostStore } from './lib/store.svelte';
	import { ENCODERS_MODULE_ID, encodersHost } from './modules/encoders-host';
	import ToastHost from './lib/ToastHost.svelte';
	import { addableModules } from './modules/addable-modules';
	import DeckWindow, { DECK_MODULE_ID } from './modules/DeckWindow.svelte';
	import LocalOutputWindow, { LOCAL_OUTPUT_MODULE_ID } from './modules/LocalOutputWindow.svelte';
	import LibraryWindow, { LIBRARY_MODULE_ID } from './modules/LibraryWindow.svelte';
	import ModuleMessages from './modules/ModuleMessages.svelte';
	import ModuleWindow from './modules/ModuleWindow.svelte';
	import TestSettingsWindow, {
		TEST_SETTINGS_MODULE_ID,
		testSettings
	} from './modules/TestSettingsWindow.svelte';
	import { windowTitle } from './modules/window-title';
	import { m } from './paraglide/messages.js';
	import type { ClosingNote } from './windows/CloseWindow.svelte';
	import WindowManager from './windows/WindowManager.svelte';
	import type { WindowSetting } from './windows/window-settings';

	// Tauri sets it for `tauri dev` and `tauri build --debug`. A release build has none of the test
	// module: the condition is then false while it builds.
	const isDebugBuild = import.meta.env.TAURI_ENV_DEBUG === 'true';

	let windowManager = $state<WindowManager>();
	const store = new HostStore();
	// One of each, so that every window of the module shows the same.
	const encodersState = new EncodersState(encodersHost(store));
	const openDialogs = $derived(
		(store.state('host', 'streamline:dialogs@1')?.open ?? []) as OpenDialog[]
	);
	const audioClock = $derived(
		(store.state('host', 'streamline:settings@1')?.['audio.clock'] ?? 'auto') as string
	);
	const clockDevices = $derived(
		(store.state('audio-clock', AUDIO_CLOCK_INTERFACE)?.devices ?? []) as ClockDevice[]
	);
	const audioBuffer = $derived(
		(store.state('host', 'streamline:settings@1')?.['audio.bufferFrames'] ?? 256) as number
	);
	const audioHost = $derived(
		(store.state('host', 'streamline:settings@1')?.['audio.host'] ?? 'auto') as AudioHost
	);

	const openToasts = $derived(
		(store.state('host', 'streamline:toasts@1')?.open ?? []) as OpenToast[]
	);
	const moduleMessages = $derived(
		store.instances('streamline:module-messages@1') as unknown as MessagesOfModule[]
	);
	const snapWindows = $derived(
		store.state('host', 'streamline:settings@1')?.['ui.snapWindows'] !== false
	);
	const askBeforeClosing = $derived(
		store.state('host', 'streamline:settings@1')?.['ui.askBeforeClosingWindow'] !== false
	);
	const dmabufRenderer = $derived(
		store.state('host', 'streamline:settings@1')?.['ui.dmabufRenderer'] === true
	);
	const askBeforeRemovingFromFolder = $derived(
		store.state('host', 'streamline:settings@1')?.['library.askBeforeRemovingFromFolder'] !== false
	);
	const checkAllMediaAtStart = $derived(
		store.state('host', 'streamline:settings@1')?.['library.checkAllMediaAtStart'] === true
	);

	const moduleSwitches = $derived(
		store.state('host', 'streamline:modules@1')?.modules as
			Record<string, ModuleSwitch_Serialize> | undefined
	);
	const modules = $derived(addableModules(moduleSwitches ?? {}));

	/** No window shows before the host said what is off, or some would come and go at the start. */
	function isShown({ moduleId }: ModuleInstance) {
		if (!moduleSwitches) return false;
		const moduleSwitch = moduleSwitches[moduleId];
		return !moduleSwitch || (moduleSwitch.enabled && !moduleSwitch.hidden);
	}

	/**
	 * What a window is called after the name of its module: the name that the user or the app gave it,
	 * and otherwise the device of a Local Output. `undefined` while that device isn't known yet.
	 */
	function ownTitleOf({ id, moduleId, title }: ModuleInstance) {
		if (title || moduleId !== LOCAL_OUTPUT_MODULE_ID || !hasAudioEngine(store)) return title;
		return outputTitle(readLocalOutputState(store.state(id, LOCAL_OUTPUT_INTERFACE)));
	}

	/** A plugin that isn't installed any more still says its name in its window. */
	function titleOf(moduleWindow: ModuleInstance) {
		const { id, moduleId } = moduleWindow;
		const title = ownTitleOf(moduleWindow) ?? '';
		const missing = store.state(id, 'streamline:module@1') as ModuleState | undefined;
		const name = moduleSwitches?.[moduleId]?.name ?? missing?.name;
		return windowTitle({ moduleId, title }, name);
	}

	/** The device of an output closes with the last window that plays on it. */
	function outputClosingNote(windowId: string): ClosingNote {
		const { status, deviceId, deviceName } = store.state(windowId, LOCAL_OUTPUT_INTERFACE) ?? {};
		const onTheDevice = store
			.instances(LOCAL_OUTPUT_INTERFACE)
			.filter((output) => output.status === 'open' && output.deviceId === deviceId);
		return {
			text: m.window_close_last_on_device({ device: String(deviceName) }),
			applies: status === 'open' && onTheDevice.length === 1,
			stops: true
		};
	}

	function closingNote({ id, moduleId }: ModuleInstance, isLast: boolean): ClosingNote | undefined {
		switch (moduleId) {
			case DECK_MODULE_ID:
				return {
					text: m.window_close_deck_playing(),
					applies: store.state(id, DECK_INTERFACE)?.isPlaying === true,
					stops: true
				};
			case LOCAL_OUTPUT_MODULE_ID:
				return isLast
					? { text: m.window_close_last_output(), applies: true, stops: true }
					: outputClosingNote(id);
			case ENCODERS_MODULE_ID:
				return {
					text: m.window_close_on_air(),
					applies: isLast && store.state('host', 'streamline:on-air@1')?.active === true,
					stops: false
				};
		}
	}

	/**
	 * The first two settings of the Library are shared by all its windows, and the app keeps them.
	 * The compact view has a default for the Library and may have a value of its own in each window.
	 */
	function windowSettings({ moduleId }: ModuleInstance): WindowSetting[] | undefined {
		if (isDebugBuild && moduleId === TEST_SETTINGS_MODULE_ID) return testSettings();
		if (moduleId !== LIBRARY_MODULE_ID) return undefined;
		return [
			{
				shared: true,
				key: 'library.askBeforeRemovingFromFolder',
				label: m.library_ask_before_removing_from_folder(),
				value: askBeforeRemovingFromFolder
			},
			{
				shared: true,
				key: 'library.checkAllMediaAtStart',
				label: m.library_check_all_media_at_start(),
				value: checkAllMediaAtStart
			},
			{ key: COMPACT_VIEW, label: m.library_compact_view(), value: false }
		];
	}

	onMount(() => store.stayConnected());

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
		{audioClock}
		{clockDevices}
		{audioBuffer}
		{audioHost}
		{snapWindows}
		{askBeforeClosing}
		{dmabufRenderer}
		{version}
		{modules}
		layouts={windowManager?.layouts() ?? []}
		onbringwindowsintoview={() => windowManager?.bringWindowsIntoView()}
		onaddmodule={(module) => windowManager?.addWindow(module)}
		onswitchlayout={(layoutId) => windowManager?.switchLayout(layoutId)}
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
		<WindowManager
			bind:this={windowManager}
			{titleOf}
			isTitleKnown={(moduleWindow) => ownTitleOf(moduleWindow) !== undefined}
			{closingNote}
			{isShown}
			{modules}
			{snapWindows}
			{askBeforeClosing}
			{windowSettings}
		>
			{#snippet content(moduleWindow, inFocus, showToast, saves)}
				{#if moduleWindow.moduleId === ENCODERS_MODULE_ID}
					<Encoders {encodersState} {showToast} />
				{:else if moduleWindow.moduleId === DECK_MODULE_ID}
					<DeckWindow deckId={moduleWindow.id} {store} {inFocus} {showToast} />
				{:else if moduleWindow.moduleId === LOCAL_OUTPUT_MODULE_ID}
					<LocalOutputWindow windowId={moduleWindow.id} {store} />
				{:else if moduleWindow.moduleId === LIBRARY_MODULE_ID}
					<LibraryWindow {store} {moduleWindow} {inFocus} {saves} {showToast} />
				{:else if isDebugBuild && moduleWindow.moduleId === TEST_SETTINGS_MODULE_ID}
					<TestSettingsWindow {saves} />
				{:else}
					<ModuleWindow
						windowId={moduleWindow.id}
						moduleId={moduleWindow.moduleId}
						{store}
						{showToast}
						resizable
					/>
				{/if}
			{/snippet}
		</WindowManager>
	</main>
	<HostStatusBar {store} {version} />
</div>
<ModuleMessages messagesByModule={moduleMessages} />
<DialogHost dialogs={openDialogs} />
<ToastHost toasts={openToasts} />
