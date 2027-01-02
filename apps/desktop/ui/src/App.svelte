<script lang="ts">
	import { DECK_INTERFACE } from '@streamline/module-deck';
	import { Encoders, EncodersState } from '@streamline/module-encoders';
	import { COMPACT_VIEW } from '@streamline/module-library';
	import {
		LOCAL_OUTPUT_INTERFACE,
		outputTitle,
		readLocalOutputState
	} from '@streamline/module-local-output';
	import {
		AUDIO_DEVICES_INTERFACE,
		MICROPHONE_INTERFACE,
		microphoneTitle,
		readInputDevices,
		readMicrophoneState
	} from '@streamline/module-microphone';
	import { onMount } from 'svelte';
	import logo from './assets/logo.svg';
	import {
		commands,
		type AudioHost,
		type ModuleInstance,
		type ModuleMessages as MessagesOfModule,
		type ModuleState,
		type ModuleSwitch_Serialize as ModuleSwitch,
		type OpenDialog,
		type OpenInstall_Serialize as OpenInstall,
		type OpenToast,
		type SettingsForm_Serialize as SettingsForm
	} from './lib/bindings';
	import { AUDIO_CLOCK_INTERFACE, hasAudioEngine, type ClockDevice } from './lib/audio-clock';
	import DialogHost from './lib/DialogHost.svelte';
	import HostMenuBar from './lib/HostMenuBar.svelte';
	import HostStatusBar from './lib/HostStatusBar.svelte';
	import { inLanguageOfApp } from './lib/in-language';
	import { HostStore } from './lib/store.svelte';
	import { ENCODERS_MODULE_ID, encodersHost } from './modules/encoders-host';
	import ToastHost from './lib/ToastHost.svelte';
	import { addableModules } from './modules/addable-modules';
	import DeckWindow, { DECK_MODULE_ID } from './modules/DeckWindow.svelte';
	import LocalOutputSettings, {
		LOCAL_OUTPUT_SETTINGS_HEIGHT
	} from './modules/LocalOutputSettings.svelte';
	import LocalOutputWindow, { LOCAL_OUTPUT_MODULE_ID } from './modules/LocalOutputWindow.svelte';
	import LibraryWindow, { LIBRARY_MODULE_ID } from './modules/LibraryWindow.svelte';
	import MicrophoneSettingsPage, {
		MICROPHONE_SETTINGS_HEIGHT
	} from './modules/MicrophoneSettingsPage.svelte';
	import MicrophoneWindow, { MICROPHONE_MODULE_ID } from './modules/MicrophoneWindow.svelte';
	import ModuleMessages from './modules/ModuleMessages.svelte';
	import ModuleWindow from './modules/ModuleWindow.svelte';
	import { pluginSettings } from './modules/plugin-settings';
	import { windowTitle } from './modules/window-title';
	import { m } from './paraglide/messages.js';
	import InstallPlugin from './plugins/InstallPlugin.svelte';
	import { PluginRemoval } from './plugins/plugin-removal.svelte';
	import RemovePlugin from './plugins/RemovePlugin.svelte';
	import type { ClosingNote } from './windows/CloseWindow.svelte';
	import WindowManager from './windows/WindowManager.svelte';
	import WindowSettings from './windows/WindowSettings.svelte';
	import { shownSettings, type PageSettings, type WindowSetting } from './windows/window-settings';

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
		store.state('host', 'streamline:modules@1')?.modules as Record<string, ModuleSwitch> | undefined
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

	const plugins = $derived(
		Object.entries(moduleSwitches ?? {})
			.filter(([, { builtIn }]) => !builtIn)
			.map(([moduleId, { name }]) => ({ moduleId, name: name ? inLanguageOfApp(name) : moduleId }))
			.sort((first, second) => first.name.localeCompare(second.name))
	);
	/** The one that the user is asked about, also while it is no longer one of `plugins`. */
	let removal = $state.raw<PluginRemoval>();
	function askToRemove(moduleId: string) {
		const plugin = plugins.find((plugin) => plugin.moduleId === moduleId);
		removal =
			plugin &&
			new PluginRemoval(moduleId, plugin.name, (keepsData) => {
				windowManager?.pluginRemoved(moduleId, keepsData);
				removal = undefined;
			});
	}
	const onAir = $derived(store.state('host', 'streamline:on-air@1')?.active === true);

	function useOf(moduleId: string) {
		if (windowManager?.hasWindowOf(moduleId)) return 'inWindows';
		// Only a plugin without a window has its state under its own id.
		return store.state(moduleId, 'streamline:module@1')?.available ? 'inBackground' : 'none';
	}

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

	const inputDevices = $derived(
		readInputDevices(store.state('audio-devices', AUDIO_DEVICES_INTERFACE))
	);

	const microphoneOf = (windowId: string) =>
		readMicrophoneState(store.state(windowId, MICROPHONE_INTERFACE));

	/**
	 * A deck can come with a song from another layout, and its position comes after all else of it. A
	 * Local Output and a microphone say which device they have once that is open.
	 */
	function isReady({ id, moduleId }: ModuleInstance) {
		if (!hasAudioEngine(store)) return true;
		if (moduleId === DECK_MODULE_ID) {
			const deck = store.state(id, DECK_INTERFACE);
			return deck?.position !== undefined || deck?.startFailed === true;
		}
		if (moduleId === LOCAL_OUTPUT_MODULE_ID) {
			const output = readLocalOutputState(store.state(id, LOCAL_OUTPUT_INTERFACE));
			return output !== undefined && output.status !== 'opening';
		}
		if (moduleId === MICROPHONE_MODULE_ID) {
			const microphone = microphoneOf(id);
			return microphone !== undefined && microphone.status !== 'opening';
		}
		return true;
	}

	/**
	 * What a window is called after the name of its module: the name that the user or the app gave it,
	 * and otherwise the device of a Local Output or a microphone. `undefined` while that device isn't
	 * known yet.
	 */
	function ownTitleOf({ id, moduleId, title }: ModuleInstance) {
		if (title || !hasAudioEngine(store)) return title;
		switch (moduleId) {
			case LOCAL_OUTPUT_MODULE_ID:
				return outputTitle(readLocalOutputState(store.state(id, LOCAL_OUTPUT_INTERFACE)));
			case MICROPHONE_MODULE_ID:
				return microphoneTitle(microphoneOf(id), inputDevices);
			default:
				return title;
		}
	}

	const pluginState = (windowId: string) =>
		store.state(windowId, 'streamline:module@1') as ModuleState | undefined;

	/** A plugin that isn't installed any more still says its name in its window. */
	function titleOf(moduleWindow: ModuleInstance) {
		const { id, moduleId } = moduleWindow;
		const title = ownTitleOf(moduleWindow) ?? '';
		const name = moduleSwitches?.[moduleId]?.name ?? pluginState(id)?.name;
		return windowTitle({ moduleId, title }, name);
	}

	const localOutputs = $derived(
		(windowManager?.windowsOf(LOCAL_OUTPUT_MODULE_ID) ?? []).map((moduleWindow) => ({
			id: moduleWindow.id,
			title: titleOf(moduleWindow)
		}))
	);

	function isTitleKnown(moduleWindow: ModuleInstance) {
		const { id, moduleId } = moduleWindow;
		const nameFrom = moduleSwitches?.[moduleId] ?? pluginState(id);
		return nameFrom !== undefined && ownTitleOf(moduleWindow) !== undefined;
	}

	/** Someone is on air over the microphone of this window. */
	const isLive = ({ id, moduleId }: Pick<ModuleInstance, 'id' | 'moduleId'>) =>
		moduleId === MICROPHONE_MODULE_ID && microphoneOf(id)?.isLive === true;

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
			case MICROPHONE_MODULE_ID:
				return {
					text: m.window_close_microphone_live(),
					applies: isLive({ moduleId, id }),
					stops: true
				};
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

	function settingsPageHeight({ moduleId }: ModuleInstance): number | undefined {
		if (moduleId === LOCAL_OUTPUT_MODULE_ID) return LOCAL_OUTPUT_SETTINGS_HEIGHT;
		if (moduleId === MICROPHONE_MODULE_ID) return MICROPHONE_SETTINGS_HEIGHT;
		return settingsForms[moduleId]?.pageHeight ?? undefined;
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
		{backgroundModules}
		{plugins}
		{modules}
		layouts={windowManager?.layouts() ?? []}
		onbringwindowsintoview={() => windowManager?.bringWindowsIntoView()}
		onopensettings={(moduleId) => (openModuleId = moduleId)}
		onremoveplugin={askToRemove}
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
			{isTitleKnown}
			{closingNote}
			{isLive}
			{isShown}
			{isReady}
			{modules}
			{snapWindows}
			{askBeforeClosing}
			{windowSettings}
			{settingsPageHeight}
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
				{:else if moduleWindow.moduleId === MICROPHONE_MODULE_ID}
					<MicrophoneWindow {store} {moduleWindow} {saves} />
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
			{#snippet settingsPage(moduleWindow, settings, saves)}
				{#if moduleWindow.moduleId === LOCAL_OUTPUT_MODULE_ID}
					<LocalOutputSettings windowId={moduleWindow.id} {store} {settings} />
				{:else if moduleWindow.moduleId === MICROPHONE_MODULE_ID}
					<MicrophoneSettingsPage {store} {moduleWindow} {settings} {saves} {localOutputs} />
				{:else}
					{@render pageInSettings(moduleWindow.id, moduleWindow.moduleId, settings)}
				{/if}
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
<!-- One question at a time, and one of the app goes first. Next to each other they would share the
focus and the keys. -->
{#if openDialogs.length === 0}
	{#if removal}
		<RemovePlugin
			{removal}
			use={useOf(removal.moduleId)}
			{onAir}
			onclose={() => (removal = undefined)}
		/>
	{:else if openInstall}
		{#key openInstall.id}
			<InstallPlugin
				install={openInstall}
				{onAir}
				isOff={!!openInstall.plugin &&
					moduleSwitches?.[openInstall.plugin.moduleId]?.enabled === false}
				showsWindows={!!openInstall.plugin && isShown(openInstall.plugin)}
				onopenwindow={async (moduleId, size) => windowManager?.openWindow(moduleId, size)}
			/>
		{/key}
	{/if}
{/if}
<DialogHost dialogs={openDialogs} />
<ToastHost toasts={openToasts} />
