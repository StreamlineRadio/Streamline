<script lang="ts">
	import { DECK_INTERFACE } from '@streamline/module-deck';
	import { Encoders, EncodersState } from '@streamline/module-encoders';
	import { COMPACT_VIEW } from '@streamline/module-library';
	import { onDestroy, onMount } from 'svelte';
	import logo from './assets/logo.svg';
	import {
		commands,
		type AudioHost,
		type ListedModule_Serialize as ListedModule,
		type ModuleInstance,
		type ModuleMessages as MessagesOfModule,
		type ModuleState,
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
	import { moduleName, windowTitle } from './modules/window-title';
	import { m } from './paraglide/messages.js';
	import InstallPlugin from './plugins/InstallPlugin.svelte';
	import { PluginList } from './plugins/plugin-list.svelte';
	import { PluginRemoval } from './plugins/plugin-removal.svelte';
	import PluginsDialog from './plugins/PluginsDialog.svelte';
	import RemovePlugin from './plugins/RemovePlugin.svelte';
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

	const listedModules = $derived(
		store.state('host', 'streamline:modules@1')?.modules as Record<string, ListedModule> | undefined
	);
	const modules = $derived(addableModules(listedModules ?? {}));

	/** Of every plugin that is loaded and has something to set, by module id. */
	const settingsForms = $derived(
		(store.state('host', 'streamline:modules@1')?.settings ?? {}) as Record<string, SettingsForm>
	);
	const settingsOfPlugins = $derived(
		new Map(Object.entries(settingsForms).map(([id, form]) => [id, pluginSettings(form)]))
	);
	/** The list of plugins while it is open. */
	let pluginList = $state.raw<PluginList>();

	const nameOf = (moduleId: string) => {
		const name = listedModules?.[moduleId]?.name;
		return name ? inLanguageOfApp(name) : moduleId;
	};
	/** A plugin without a window, whose settings are open from the list. */
	let openModuleId = $state<string>();
	const openForm = $derived(openModuleId === undefined ? undefined : settingsForms[openModuleId]);

	/** The one that the user is asked about, also while it is no longer one of the modules. */
	let removal = $state.raw<PluginRemoval>();
	function askToRemove(moduleId: string) {
		removal = new PluginRemoval(moduleId, nameOf(moduleId), (keepsData) => {
			windowManager?.pluginRemoved(moduleId, keepsData);
			removal = undefined;
		});
	}
	const onAir = $derived(store.state('host', 'streamline:on-air@1')?.active === true);

	// A new install waits while the app asks something or a removal does, or it would come on top.
	let shownInstallId = $state<number>();
	$effect.pre(() => {
		if (openDialogs.length === 0 && !removal) shownInstallId = openInstall?.id;
	});
	const shownInstall = $derived(openInstall?.id === shownInstallId ? openInstall : undefined);

	function useOf(moduleId: string) {
		if (windowManager?.hasWindowOf(moduleId)) return 'inWindows';
		// Only a plugin without a window has its state under its own id.
		return store.state(moduleId, 'streamline:module@1')?.available ? 'inBackground' : 'none';
	}

	// One that is turned off takes its settings along, and doesn't open them when it comes back.
	$effect(() => {
		if (!openForm) openModuleId = undefined;
	});

	/** No window shows before the host said what is off, or some would come and go at the start. */
	function isShown({ moduleId }: { moduleId: string }) {
		if (!listedModules) return false;
		const listed = listedModules[moduleId];
		return !listed || (listed.enabled && !listed.hidden);
	}

	const moduleIn = (windowId: string) =>
		store.state(windowId, 'streamline:module@1') as ModuleState | undefined;

	/** What comes after the name of the module: that of the user, or else that of the module. */
	const ownTitleOf = ({ id, title }: ModuleInstance) => title || (moduleIn(id)?.windowName ?? '');

	/** The window of a plugin that isn't installed any more keeps its title. */
	function titleOf(moduleWindow: ModuleInstance) {
		const { id, moduleId } = moduleWindow;
		const title = ownTitleOf(moduleWindow);
		return windowTitle(
			{ moduleId, title },
			listedModules?.[moduleId]?.title ?? moduleIn(id)?.title
		);
	}

	function pluginNameOf({ id, moduleId }: ModuleInstance) {
		const listed = listedModules?.[moduleId];
		if (listed?.builtIn) return undefined;
		return moduleName(moduleId, listed?.name ?? moduleIn(id)?.name);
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
		{modules}
		onbringwindowsintoview={() => windowManager?.bringWindowsIntoView()}
		onopenplugins={() => (pluginList = new PluginList())}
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
			{pluginNameOf}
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
						onremove={() => askToRemove(moduleWindow.moduleId)}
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
<ModuleMessages messagesByModule={moduleMessages} />
<!-- The dialogs lie on each other in this order, and only the top one can be used. -->
{#if pluginList && listedModules}
	<PluginsDialog
		list={pluginList}
		modules={listedModules}
		appVersion={version}
		hasWindowOf={(moduleId) => windowManager?.hasWindowOf(moduleId) ?? false}
		hasSettings={(moduleId) => settingsForms[moduleId]?.isHeadless ?? false}
		onopensettings={(moduleId) => (openModuleId = moduleId)}
		onremove={askToRemove}
		onclose={() => (pluginList = undefined)}
	/>
{/if}
{#if openModuleId && openForm && windowManager}
	{@const moduleId = openModuleId}
	{@const { pageHeight } = openForm}
	{#snippet pageContent(settings: PageSettings)}
		{@render pageInSettings(moduleId, moduleId, settings)}
	{/snippet}
	{#key moduleId}
		<WindowSettings
			windowTitle={inLanguageOfApp(openForm.name)}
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
{#if removal}
	<RemovePlugin
		{removal}
		use={useOf(removal.moduleId)}
		{onAir}
		onclose={() => (removal = undefined)}
	/>
{:else if shownInstall}
	{#key shownInstall.id}
		<InstallPlugin
			install={shownInstall}
			{onAir}
			isOff={!!shownInstall.plugin &&
				listedModules?.[shownInstall.plugin.moduleId]?.enabled === false}
			showsWindows={!!shownInstall.plugin && isShown(shownInstall.plugin)}
			onopenwindow={async (moduleId, size) => {
				await windowManager?.openWindow(moduleId, size);
				// The list would be in front of that window.
				pluginList = undefined;
			}}
		/>
	{/key}
{/if}
<DialogHost dialogs={openDialogs} />
<ToastHost toasts={openToasts} />
