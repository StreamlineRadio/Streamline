<script lang="ts">
	import { DECK_INTERFACE } from '@streamline/module-deck';
	import { Encoders, EncodersState } from '@streamline/module-encoders';
	import { COMPACT_VIEW } from '@streamline/module-library';
	import { onDestroy, onMount } from 'svelte';
	import logo from './assets/logo.svg';
	import {
		commands,
		type AudioHost,
		type ModuleInstance,
		type ModuleMessages as MessagesOfModule,
		type ModuleState,
		type ModuleSwitch_Serialize,
		type OpenDialog,
		type OpenInstall_Serialize as OpenInstall,
		type OpenToast,
		type SettingsForm_Serialize as SettingsForm
	} from './lib/bindings';
	import DialogHost from './lib/DialogHost.svelte';
	import HostMenuBar from './lib/HostMenuBar.svelte';
	import HostStatusBar from './lib/HostStatusBar.svelte';
	import { inLanguageOfApp } from './lib/in-language';
	import { HostStore } from './lib/store.svelte';
	import { ENCODERS_MODULE_ID, encodersHost } from './modules/encoders-host';
	import ToastHost from './lib/ToastHost.svelte';
	import { addableModules } from './modules/addable-modules';
	import DeckWindow, { DECK_MODULE_ID } from './modules/DeckWindow.svelte';
	import LocalOutputWindow, { LOCAL_OUTPUT_MODULE_ID } from './modules/LocalOutputWindow.svelte';
	import { LocalOutputWindows } from './modules/local-output-windows.svelte';
	import LibraryWindow, { LIBRARY_MODULE_ID } from './modules/LibraryWindow.svelte';
	import ModuleMessages from './modules/ModuleMessages.svelte';
	import ModuleWindow from './modules/ModuleWindow.svelte';
	import { pluginSettings } from './modules/plugin-settings';
	import { windowTitle } from './modules/window-title';
	import { m } from './paraglide/messages.js';
	import InstallPlugin from './plugins/InstallPlugin.svelte';
	import type { ClosingNote } from './windows/CloseWindow.svelte';
	import WindowManager from './windows/WindowManager.svelte';
	import WindowSettings from './windows/WindowSettings.svelte';
	import { shownSettings, type PageSettings, type WindowSetting } from './windows/window-settings';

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
	const openInstall = $derived(
		(store.state('host', 'streamline:plugin-install@1')?.open ?? null) as OpenInstall | null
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

	/** Of every plugin that is loaded and has something to set, by module id. */
	const settingsForms = $derived(
		(store.state('host', 'streamline:modules@1')?.settings ?? {}) as Record<string, SettingsForm>
	);
	const settingsOfPlugins = $derived(
		new Map(Object.entries(settingsForms).map(([id, form]) => [id, pluginSettings(form)]))
	);
	/** The plugins without a window, which have no gear for their settings. */
	const backgroundModules = $derived(
		Object.entries(settingsForms)
			.filter(([, { isHeadless }]) => isHeadless)
			.map(([moduleId, { name }]) => ({ moduleId, name: inLanguageOfApp(name) }))
			.sort((first, second) => first.name.localeCompare(second.name))
	);
	/** The one of those whose settings are open. */
	let openModuleId = $state<string>();
	const openModule = $derived(backgroundModules.find(({ moduleId }) => moduleId === openModuleId));

	// One that is turned off takes its settings along, and doesn't open them when it comes back.
	$effect(() => {
		if (!openModule) openModuleId = undefined;
	});

	/** No window shows before the host said what is off, or some would come and go at the start. */
	function isShown({ moduleId }: { moduleId: string }) {
		if (!moduleSwitches) return false;
		const moduleSwitch = moduleSwitches[moduleId];
		return !moduleSwitch || (moduleSwitch.enabled && !moduleSwitch.hidden);
	}

	/** A plugin that isn't installed any more still says its name in its window. */
	function titleOf(moduleWindow: ModuleInstance) {
		const { id, moduleId } = moduleWindow;
		const missing = store.state(id, 'streamline:module@1') as ModuleState | undefined;
		return windowTitle(moduleWindow, moduleSwitches?.[moduleId]?.name ?? missing?.name);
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
				return { text: m.window_close_last_output(), applies: isLast, stops: true };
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
		if (moduleId !== LIBRARY_MODULE_ID) return settingsOfPlugins.get(moduleId);
		return [
			{
				shared: 'app',
				key: 'library.askBeforeRemovingFromFolder',
				label: m.library_ask_before_removing_from_folder(),
				value: askBeforeRemovingFromFolder
			},
			{
				shared: 'app',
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
		{audioHost}
		{snapWindows}
		{askBeforeClosing}
		{dmabufRenderer}
		{version}
		{backgroundModules}
		{modules}
		onbringwindowsintoview={() => windowManager?.bringWindowsIntoView()}
		onopensettings={(moduleId) => (openModuleId = moduleId)}
		onaddmodule={(module) => windowManager?.addWindow(module)}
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
			{closingNote}
			{isShown}
			{modules}
			{snapWindows}
			{askBeforeClosing}
			{windowSettings}
			settingsPageHeight={({ moduleId }) => settingsForms[moduleId]?.pageHeight ?? undefined}
		>
			{#snippet content(moduleWindow, inFocus, showToast, saves)}
				{#if moduleWindow.moduleId === ENCODERS_MODULE_ID}
					<Encoders {encodersState} {showToast} />
				{:else if moduleWindow.moduleId === DECK_MODULE_ID}
					<DeckWindow deckId={moduleWindow.id} {store} {inFocus} {showToast} />
				{:else if moduleWindow.moduleId === LOCAL_OUTPUT_MODULE_ID}
					<LocalOutputWindow windows={localOutputWindows} />
				{:else if moduleWindow.moduleId === LIBRARY_MODULE_ID}
					<LibraryWindow {store} {moduleWindow} {inFocus} {saves} {showToast} />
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
			{#snippet settingsPage(moduleWindow, settings)}
				{@render pageInSettings(moduleWindow.id, moduleWindow.moduleId, settings)}
			{/snippet}
		</WindowManager>
	</main>
	<HostStatusBar {store} {version} />
</div>
{#snippet pageInSettings(windowId: string, moduleId: string, settings: PageSettings)}
	<ModuleWindow {windowId} {moduleId} {store} {settings} />
{/snippet}
{#if openModule && windowManager}
	{@const { moduleId, name } = openModule}
	{@const pageHeight = settingsForms[moduleId].pageHeight}
	{#snippet pageContent(settings: PageSettings)}
		{@render pageInSettings(moduleId, moduleId, settings)}
	{/snippet}
	{#key moduleId}
		<WindowSettings
			windowTitle={name}
			settings={shownSettings(settingsOfPlugins.get(moduleId) ?? [], {
				window: '{}',
				defaults: windowManager.defaultsOf(moduleId),
				shared: '{}'
			})}
			page={pageHeight ? { height: pageHeight, content: pageContent } : undefined}
			onchange={async (key, value) => windowManager?.saveDefaults(moduleId, { [key]: value })}
			onclose={() => (openModuleId = undefined)}
		/>
	{/key}
{/if}
<ModuleMessages messagesByModule={moduleMessages} />
<!-- A question of the app goes first. Next to each other the two would share the focus and the keys. -->
{#if openInstall && openDialogs.length === 0}
	{#key openInstall.id}
		<InstallPlugin
			install={openInstall}
			showsWindows={!!openInstall.plugin && isShown(openInstall.plugin)}
			onopenwindow={async (moduleId, size) => windowManager?.openWindow(moduleId, size)}
		/>
	{/key}
{/if}
<DialogHost dialogs={openDialogs} />
<ToastHost toasts={openToasts} />
