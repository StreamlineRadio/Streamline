<script lang="ts">
	import { ContextMenu, IconButton, type ShowToast } from '@streamline/components';
	import {
		faChevronDown,
		faChevronUp,
		faCircleExclamation,
		faGear,
		faXmark,
		faPlus
	} from '@fortawesome/free-solid-svg-icons';
	import { onMount, tick, type Snippet } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import type { AddableModule } from '../modules/addable-modules';
	import { windowTitle } from '../modules/window-title';
	import { commands, type ModuleInstance, type SettingKey } from '../lib/bindings';
	import type { Size } from './geometry';
	import { clipAround, movedBy, overlaps, without, withShadow } from '../meters/holes';
	import { MeterCanvas, setMeterCanvas, type MeterHoles } from '../meters/meter-canvas';
	import { m } from '../paraglide/messages.js';
	import CloseWindow, { type ClosingNote } from './CloseWindow.svelte';
	import { DialogLayer, type LayerDialog } from './dialog-layer.svelte';
	import Dimmed from './Dimmed.svelte';
	import { MINIMIZED_HEIGHT } from './geometry';
	import { interactDialog, interactWindow } from './interact-window';
	import ModuleToasts from './ModuleToasts.svelte';
	import { WindowModel } from './window-model.svelte';
	import WindowDialogs from './WindowDialogs.svelte';
	import {
		shownSettings,
		type PageSettings,
		type SettingValue,
		type WindowSaves,
		type WindowSetting
	} from './window-settings';
	import { WindowToasts } from './window-toasts.svelte';
	import WindowSettings from './WindowSettings.svelte';
	import WindowTitle from './WindowTitle.svelte';

	let {
		content,
		windowSettings,
		settingsPageHeight,
		settingsPage,
		titleOf = windowTitle,
		isTitleKnown = () => true,
		closingNote,
		isLive = () => false,
		isShown = () => true,
		isReady = () => true,
		modules = [],
		snapWindows = true,
		askBeforeClosing = true
	}: {
		/**
		 * What a window shows. The second value says whether it is the window in focus, which it is
		 * not while the user works in a dialog of it. The third is how its module shows a toast in it,
		 * the fourth how its module saves its settings.
		 */
		content?: Snippet<[ModuleInstance, boolean, ShowToast, WindowSaves]>;
		/** The settings of the module of a window. A window without any, and without a page, gets no gear. */
		windowSettings?: (moduleWindow: ModuleInstance) => WindowSetting[] | undefined;
		/** Of the page that the module has in its settings dialog, when it has one. */
		settingsPageHeight?: (moduleWindow: ModuleInstance) => number | undefined;
		settingsPage?: Snippet<[ModuleInstance, PageSettings, WindowSaves]>;
		titleOf?: (moduleWindow: ModuleInstance) => string;
		/** Whether `titleOf` gives the whole title. Until it does, the title bar waits with it for a moment. */
		isTitleKnown?: (moduleWindow: ModuleInstance) => boolean;
		/** What the question before closing a window adds. The second value: no other window has its module. */
		closingNote?: (moduleWindow: ModuleInstance, isLast: boolean) => ClosingNote | undefined;
		/** Whether someone talks on air in a window. Its title bar is red then, also while it is minimized. */
		isLive?: (moduleWindow: ModuleInstance) => boolean;
		/** Whether a window is on screen. One that comes back has its place and size again. */
		isShown?: (moduleWindow: ModuleInstance) => boolean;
		/** Whether a window can show all of its module. Those of another layout wait for it a moment. */
		isReady?: (moduleWindow: ModuleInstance) => boolean;
		/** The modules the user can add a window of. */
		modules?: AddableModule[];
		snapWindows?: boolean;
		/** Whether closing a window asks first. One that stops something when it closes always does. */
		askBeforeClosing?: boolean;
	} = $props();

	const model = new WindowModel(
		(moduleWindow) => isShown(moduleWindow),
		(moduleWindow) => isReady(moduleWindow)
	);
	const dialogLayer = new DialogLayer(model);
	const windowToasts = new WindowToasts();
	let meterHoles = $state.raw<MeterHoles>();
	const meterCanvas = setMeterCanvas(new MeterCanvas((holes) => (meterHoles = holes)));

	/** The windows whose settings are open. */
	const settingsOpenIn = new SvelteSet<string>();

	/** The windows that ask whether to close. */
	const askingIn = new SvelteSet<string>();

	/** By the id of the window. What a title goes by can be gone before the window is. */
	const lastTitles: Record<string, string> = {};

	function knownTitleOf(moduleWindow: ModuleInstance): string | undefined {
		if (isTitleKnown(moduleWindow)) lastTitles[moduleWindow.id] = titleOf(moduleWindow);
		return lastTitles[moduleWindow.id];
	}

	function rename(windowId: string, name: string) {
		delete lastTitles[windowId];
		model.rename(windowId, name);
	}

	/** The toasts and the dialogs of a window go with it, and so does the focus. */
	const forgetWhenGone = (windowId: string) => () => () => {
		windowToasts.forget(windowId);
		settingsOpenIn.delete(windowId);
		askingIn.delete(windowId);
		delete lastTitles[windowId];
		if (focusedId === windowId) focusedId = undefined;
	};

	function declaredSettings(moduleWindow: ModuleInstance) {
		const declared = windowSettings?.(moduleWindow);
		return declared?.length || settingsPageHeight?.(moduleWindow) ? (declared ?? []) : undefined;
	}

	/** What the window shows for each setting of its module: its own value, the default, or the standard value. */
	function shownIn(moduleWindow: ModuleInstance, declared: WindowSetting[]) {
		return shownSettings(declared, {
			window: moduleWindow.settingsJson,
			defaults: model.defaultsOf(moduleWindow.moduleId),
			shared: model.singletonChoicesJson
		});
	}

	function openSettings(instanceId: string) {
		model.forgetSingletonChoices();
		settingsOpenIn.add(instanceId);
	}

	function saveSetting(
		moduleWindow: ModuleInstance,
		declared: WindowSetting[],
		key: string,
		value: SettingValue
	) {
		switch (declared.find((setting) => setting.key === key)?.shared) {
			case 'app':
				return model.saveSingletonSetting(key as SettingKey, value as boolean);
			case 'module':
				return model.saveDefaults(moduleWindow.moduleId, { [key]: value });
			default:
				return model.saveSettings([moduleWindow.id], { [key]: value });
		}
	}

	function savesOf(moduleWindow: ModuleInstance): WindowSaves {
		return {
			settingValue: (key) => {
				const declared = declaredSettings(moduleWindow);
				return (
					declared &&
					shownIn(moduleWindow, declared).find((setting) => setting.key === key && !setting.shared)
						?.value
				);
			},
			saveSettings: (changes) => model.saveSettings([moduleWindow.id], changes),
			saveSingletonSetting: (key, value) => model.saveSingletonSetting(key, value)
		};
	}

	function showProblems({ id, minimized }: ModuleInstance) {
		windowToasts.unfoldAll(id);
		if (minimized) model.setMinimized(id, false);
	}

	const ofWindow = (declared: WindowSetting[]) => declared.filter((setting) => !setting.shared);

	export function bringWindowsIntoView() {
		model.bringIntoView();
	}

	export function layouts() {
		return model.layouts;
	}

	export function switchLayout(layoutId: string) {
		model.switchLayout(layoutId).catch((err) => console.warn('cannot show the layout', err));
	}

	/** Opens a window of the module, or brings the one it has to the front, and gives it the focus. */
	export async function openWindow(moduleId: string, size: Size) {
		focusedId = await model.open(moduleId, size);
	}

	/** In the order of the layout. */
	export function windowsOf(moduleId: string) {
		return model.windows.filter((moduleWindow) => moduleWindow.moduleId === moduleId);
	}

	export function hasWindowOf(moduleId: string) {
		return windowsOf(moduleId).length > 0;
	}

	/** The plugin is gone. Its windows stay, and their settings don't open by themselves when it is back. */
	export function pluginRemoved(moduleId: string, keepsData: boolean) {
		for (const { id } of model.windows.filter((it) => it.moduleId === moduleId)) {
			settingsOpenIn.delete(id);
		}
		if (!keepsData) model.forgetSettings(moduleId);
	}

	/** What the user chose for all windows of a module, or for a module without one, as JSON. */
	export function defaultsOf(moduleId: string) {
		return model.defaultsOf(moduleId);
	}

	export function saveDefaults(moduleId: string, changes: Record<string, unknown>) {
		return model.saveDefaults(moduleId, changes);
	}

	const windowsOver = ({ zIndex }: ModuleInstance) =>
		model.shown.filter((other) => other.zIndex > zIndex);

	/** The canvas with the meters is below all windows, so a meter goes through those below its own. */
	function clipBelowMeters(moduleWindow: ModuleInstance) {
		const { x, y, width, height } = model.rectOf(moduleWindow);
		const holes = windowsOver(moduleWindow)
			.flatMap((other) => {
				const holesOfOther = meterHoles?.get(other.id);
				if (!holesOfOther) return [];
				const { x: otherX, y: otherY } = model.rectOf(other);
				// What another window is over doesn't show anyway.
				const covered = windowsOver(other).map((window) => model.rectOf(window));
				return holesOfOther.flatMap((hole) => without(movedBy(hole, otherX, otherY), covered));
			})
			.map((hole) => movedBy(hole, -x, -y))
			.filter((hole) => overlaps(hole, withShadow({ width, height })));
		return clipAround(holes, { width, height });
	}

	$effect(() => {
		for (const moduleWindow of model.shown) void [model.rectOf(moduleWindow), moduleWindow.zIndex];
		meterCanvas.layOut();
	});

	let workspace: HTMLElement;
	/** Where the user asked for the menu with the modules. */
	let menuAt = $state<{ x: number; y: number }>();

	const menuItems = $derived([
		{
			label: m.menu_add_window(),
			items:
				modules.length > 0
					? modules.map((module) => ({
							label: module.name,
							icon: faPlus,
							onselect: () => addWindow(module)
						}))
					: [{ label: m.no_modules_to_add(), disabled: true }]
		}
	]);

	function openMenu(event: MouseEvent) {
		if (event.target !== workspace) return;
		event.preventDefault();
		menuAt = { x: event.clientX, y: event.clientY };
	}

	/** The focus goes to the new window, so the keyboard goes on from there. */
	export async function addWindow({ id, size }: AddableModule) {
		try {
			const windowId = await model.add(id, size);
			await tick();
			workspace.querySelector<HTMLElement>(`[data-window-id="${windowId}"] button`)?.focus();
		} catch (err) {
			console.warn('cannot add the window', err);
		}
	}

	const noteOf = (moduleWindow: ModuleInstance) =>
		closingNote?.(
			moduleWindow,
			model.windows.filter(({ moduleId }) => moduleId === moduleWindow.moduleId).length === 1
		);

	function askToClose(moduleWindow: ModuleInstance) {
		const note = noteOf(moduleWindow);
		if (askBeforeClosing || (note?.stops && note.applies)) askingIn.add(moduleWindow.id);
		else closeWindow(moduleWindow.id);
	}

	/**
	 * The focus was in the window. It doesn't go into another one, whose module would then get the
	 * next keys, such as the arrows that seek in a deck.
	 */
	async function closeWindow(windowId: string) {
		model.remove(windowId);
		await tick();
		if (document.activeElement !== document.body) return;
		// Only for now: a press on a plain part of a window would give it the focus too.
		workspace.tabIndex = -1;
		workspace.focus();
	}

	function stopAsking() {
		commands
			.settingsSet('ui.askBeforeClosingWindow', false)
			.catch((err) => console.warn('cannot save the setting of the close question', err));
	}

	/** The window the user works in. None when that is another part of the app, such as the header. */
	let focusedId = $state<string>();

	// A press on a plain part of a window takes the focus from the page, so the pointer counts too.
	// Nothing happens when the app itself loses the focus: the window stays the one in focus, as it
	// does behind a dialog.
	function followFocus({ target }: Event) {
		if (!(target instanceof Element)) return;
		const { windowId, dialogOf } =
			target.closest<HTMLElement>('[data-window-id], [data-dialog-of]')?.dataset ?? {};
		const ownerId = windowId ?? dialogOf;
		if (ownerId || !target.closest('[data-modal]')) focusedId = ownerId;
	}

	/** The browser gives the size once the dialog is drawn, and again whenever it changes. */
	const measure = (dialog: LayerDialog) => (slot: HTMLElement) => {
		const observer = new ResizeObserver(() =>
			dialogLayer.resize(dialog, { width: slot.offsetWidth, height: slot.offsetHeight })
		);
		observer.observe(slot);
		return () => observer.disconnect();
	};

	// Without Tauri (plain vite) there is no IPC: the workspace then stays empty.
	onMount(() => {
		model.load().catch((err) => console.warn('cannot load the layout', err));
	});
</script>

<svelte:window onpointerdowncapture={followFocus} onfocusincapture={followFocus} />

<!-- Not `overflow-hidden`: that still scrolls to a focused control, so all windows seem to move. -->
<div
	bind:this={workspace}
	class="absolute inset-0 overflow-clip focus:outline-none"
	role="group"
	aria-label={m.window_workspace()}
	oncontextmenu={openMenu}
	onblur={() => workspace.removeAttribute('tabindex')}
	bind:clientWidth={model.viewport.width}
	bind:clientHeight={model.viewport.height}
>
	<canvas class="pointer-events-none absolute" aria-hidden="true" {@attach meterCanvas.attach}
	></canvas>
	{#each model.shown as moduleWindow (moduleWindow.id)}
		{@const rect = model.rectOf(moduleWindow)}
		{@const showToast = windowToasts.showIn(moduleWindow.id)}
		{@const knownTitle = knownTitleOf(moduleWindow)}
		{@const title = knownTitle ?? titleOf(moduleWindow)}
		{@const declared = declaredSettings(moduleWindow)}
		{@const ownMeterHoles = meterHoles?.get(moduleWindow.id)}
		{@const { minimized } = moduleWindow}
		{@const hiddenProblems = minimized
			? windowToasts.problemsIn(moduleWindow.id)
			: windowToasts.foldedIn(moduleWindow.id)}
		<section
			class={[
				'absolute flex flex-col rounded-lg border border-primary-700 shadow-xl data-in-focus:border-secondary-600',
				!ownMeterHoles && 'bg-primary-900'
			]}
			style:left="{rect.x}px"
			style:top="{rect.y}px"
			style:width="{rect.width}px"
			style:height="{rect.height}px"
			style:z-index={moduleWindow.zIndex}
			style:clip-path={clipBelowMeters(moduleWindow)}
			aria-label={title}
			data-window-id={moduleWindow.id}
			data-in-focus={moduleWindow.id === focusedId ? '' : undefined}
			onpointerdowncapture={() => model.bringToFront(moduleWindow.id)}
			onfocusin={() => model.bringToFront(moduleWindow.id)}
			{@attach interactWindow({
				resizable: !minimized,
				onMove: (dx, dy, bypassSnap) =>
					model.moveBy(moduleWindow.id, dx, dy, snapWindows && !bypassSnap),
				onResize: (delta, edges, bypassSnap) =>
					model.resizeBy(moduleWindow.id, delta, snapWindows && !bypassSnap ? edges : undefined),
				onEnd: () => model.endGesture(moduleWindow.id)
			})}
			{@attach forgetWhenGone(moduleWindow.id)}
		>
			{#if ownMeterHoles}
				<!-- The background of the window, which the meters of its module show through. -->
				<div
					class="absolute -inset-px -z-10 rounded-lg border border-transparent bg-primary-900"
					style:clip-path={clipAround(ownMeterHoles, rect)}
				></div>
			{/if}
			<WindowDialogs
				layer={dialogLayer}
				windowId={moduleWindow.id}
				inFocus={moduleWindow.id === focusedId}
			>
				<div
					class={[
						'flex h-8 shrink-0 items-center',
						isLive(moduleWindow) ? 'bg-danger-700' : 'bg-primary-800'
					]}
				>
					<WindowTitle
						{title}
						isKnown={knownTitle !== undefined}
						name={moduleWindow.title}
						moduleName={titleOf({ ...moduleWindow, title: '' })}
						windowRect={rect}
						onrename={(name) => rename(moduleWindow.id, name)}
					/>
					{#if hiddenProblems > 0}
						<div class="shrink-0 pr-1">
							<IconButton
								icon={faCircleExclamation}
								title={m.window_problems_show({ count: hiddenProblems })}
								size="xs"
								active
								activeVariant="danger"
								onclick={() => showProblems(moduleWindow)}
							/>
						</div>
					{/if}
					{#if declared}
						<div class="shrink-0 pr-1">
							<IconButton
								icon={faGear}
								title={m.window_settings()}
								size="xs"
								onclick={() => openSettings(moduleWindow.id)}
							/>
						</div>
					{/if}
					<div class="shrink-0 pr-1">
						<IconButton
							icon={minimized ? faChevronDown : faChevronUp}
							title={minimized ? m.window_restore() : m.window_minimize()}
							size="xs"
							onclick={() => model.setMinimized(moduleWindow.id, !minimized)}
						/>
					</div>
					<div class="shrink-0 pr-2">
						<IconButton
							icon={faXmark}
							title={m.window_close()}
							size="xs"
							onclick={() => askToClose(moduleWindow)}
						/>
					</div>
				</div>
				<!-- Minimized, the module stays as big as it was under the title bar, so it goes on as it is. -->
				<div
					class={['relative overflow-hidden', minimized ? 'invisible shrink-0' : 'min-h-0 flex-1']}
					style:height={minimized ? `${moduleWindow.height - MINIMIZED_HEIGHT}px` : undefined}
					inert={minimized}
				>
					{@render content?.(
						moduleWindow,
						moduleWindow.id === focusedId && !minimized && !dialogLayer.has(moduleWindow.id),
						showToast,
						savesOf(moduleWindow)
					)}
					<ModuleToasts
						toasts={windowToasts.in(moduleWindow.id)}
						paused={minimized || dialogLayer.has(moduleWindow.id)}
						onclose={(toastId) => windowToasts.close(moduleWindow.id, toastId)}
						onfold={(toastId) => windowToasts.fold(moduleWindow.id, toastId)}
						onfit={(fits) => windowToasts.setFit(moduleWindow.id, fits)}
					/>
				</div>
				{#if declared && settingsOpenIn.has(moduleWindow.id)}
					{@const pageHeight = settingsPageHeight?.(moduleWindow)}
					{#snippet pageContent(settings: PageSettings)}
						{@render settingsPage?.(moduleWindow, settings, savesOf(moduleWindow))}
					{/snippet}
					<WindowSettings
						windowTitle={title}
						settings={shownIn(moduleWindow, declared)}
						page={pageHeight ? { height: pageHeight, content: pageContent } : undefined}
						onchange={(key, value) => saveSetting(moduleWindow, declared, key, value)}
						onreset={(key) => model.saveSettings([moduleWindow.id], { [key]: undefined })}
						onmakedefault={() => model.makeDefault(moduleWindow.id, ofWindow(declared), false)}
						onuseforall={() => model.makeDefault(moduleWindow.id, ofWindow(declared), true)}
						onclose={() => settingsOpenIn.delete(moduleWindow.id)}
					/>
				{/if}
				{#if askingIn.has(moduleWindow.id)}
					<CloseWindow
						windowTitle={title}
						addable={modules.some(({ id }) => id === moduleWindow.moduleId)}
						note={noteOf(moduleWindow)}
						onclose={(dontAskAgain) => {
							if (dontAskAgain) stopAsking();
							closeWindow(moduleWindow.id);
						}}
						oncancel={() => askingIn.delete(moduleWindow.id)}
					/>
				{/if}
			</WindowDialogs>
		</section>
	{/each}
	{#each model.guides as guide (`${guide.orientation}-${guide.position}`)}
		<div
			class={[
				'pointer-events-none absolute bg-secondary-500',
				guide.orientation === 'vertical'
					? 'inset-y-0 w-0.5 -translate-x-1/2'
					: 'inset-x-0 h-0.5 -translate-y-1/2'
			]}
			style:left={guide.orientation === 'vertical' ? `${guide.position}px` : undefined}
			style:top={guide.orientation === 'horizontal' ? `${guide.position}px` : undefined}
			style:z-index={model.windows.length + 1}
			aria-hidden="true"
			data-snap-guide={guide.orientation}
		></div>
	{/each}
	{#each dialogLayer.dialogs as dialog (dialog.id)}
		{@const { x, y } = dialogLayer.rectOf(dialog)}
		<div
			class="absolute"
			style:left="{x}px"
			style:top="{y}px"
			style:z-index={dialogLayer.zIndexOf(dialog)}
			data-dialog-of={dialog.windowId}
			onpointerdowncapture={() => model.bringToFront(dialog.windowId)}
			onfocusin={() => model.bringToFront(dialog.windowId)}
			{@attach (slot) => slot.prepend(dialog.element)}
			{@attach measure(dialog)}
			{@attach interactDialog((dx, dy) => dialogLayer.moveBy(dialog, dx, dy))}
		>
			{#if !dialogLayer.isTop(dialog)}
				<Dimmed onpress={() => dialogLayer.focusTop(dialog.windowId)} />
			{/if}
		</div>
	{/each}
</div>

{#if menuAt}
	<ContextMenu
		items={menuItems}
		label={m.menu_modules()}
		x={menuAt.x}
		y={menuAt.y}
		onClose={() => (menuAt = undefined)}
	/>
{/if}
