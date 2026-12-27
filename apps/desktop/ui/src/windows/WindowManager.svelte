<script lang="ts">
	import { IconButton, type ShowToast } from '@streamline/components';
	import { faCircleExclamation, faGear } from '@fortawesome/free-solid-svg-icons';
	import { onMount, type Snippet } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { windowTitle } from '../modules/window-title';
	import type { ModuleInstance, SettingKey } from '../lib/bindings';
	import type { Size } from './geometry';
	import { clipAround, movedBy, overlaps, without, withShadow } from '../meters/holes';
	import { MeterCanvas, setMeterCanvas, type MeterHoles } from '../meters/meter-canvas';
	import { m } from '../paraglide/messages.js';
	import { DialogLayer, type LayerDialog } from './dialog-layer.svelte';
	import Dimmed from './Dimmed.svelte';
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

	let {
		content,
		windowSettings,
		settingsPageHeight,
		settingsPage,
		isShown = () => true,
		snapWindows = true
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
		settingsPage?: Snippet<[ModuleInstance, PageSettings]>;
		/** Whether a window is on screen. One that comes back has its place and size again. */
		isShown?: (moduleWindow: ModuleInstance) => boolean;
		snapWindows?: boolean;
	} = $props();

	const model = new WindowModel((moduleWindow) => isShown(moduleWindow));
	const dialogLayer = new DialogLayer(model);
	const windowToasts = new WindowToasts();
	let meterHoles = $state.raw<MeterHoles>();
	const meterCanvas = setMeterCanvas(new MeterCanvas((holes) => (meterHoles = holes)));

	/** The windows whose settings are open. */
	const settingsOpenIn = new SvelteSet<string>();

	/** The toasts and the settings of a window go with it, and so does the focus. */
	const forgetWhenGone = (windowId: string) => () => () => {
		windowToasts.forget(windowId);
		settingsOpenIn.delete(windowId);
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

	const ofWindow = (declared: WindowSetting[]) => declared.filter((setting) => !setting.shared);

	export function bringWindowsIntoView() {
		model.bringIntoView();
	}

	/** Opens a window of the module, or brings the one it has to the front, and gives it the focus. */
	export async function openWindow(moduleId: string, size: Size) {
		focusedId = await model.open(moduleId, size);
	}

	export function hasWindowOf(moduleId: string) {
		return model.windows.some((moduleWindow) => moduleWindow.moduleId === moduleId);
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
	class="absolute inset-0 overflow-clip"
	bind:clientWidth={model.viewport.width}
	bind:clientHeight={model.viewport.height}
>
	<canvas class="pointer-events-none absolute" aria-hidden="true" {@attach meterCanvas.attach}
	></canvas>
	{#each model.shown as moduleWindow (moduleWindow.id)}
		{@const rect = model.rectOf(moduleWindow)}
		{@const showToast = windowToasts.showIn(moduleWindow.id)}
		{@const title = windowTitle(moduleWindow)}
		{@const declared = declaredSettings(moduleWindow)}
		{@const ownMeterHoles = meterHoles?.get(moduleWindow.id)}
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
				<div class="flex h-8 shrink-0 items-center bg-primary-800">
					<div
						class="min-w-0 flex-1 truncate px-3 text-xs leading-8 font-medium text-primary-100"
						data-drag-handle
					>
						{title}
					</div>
					{#if windowToasts.foldedIn(moduleWindow.id) > 0}
						<div class="shrink-0 pr-1">
							<IconButton
								icon={faCircleExclamation}
								title={m.window_problems_show({ count: windowToasts.foldedIn(moduleWindow.id) })}
								size="xs"
								active
								activeVariant="danger"
								onclick={() => windowToasts.unfoldAll(moduleWindow.id)}
							/>
						</div>
					{/if}
					{#if declared}
						<div class="shrink-0 pr-2">
							<IconButton
								icon={faGear}
								title={m.window_settings()}
								size="xs"
								onclick={() => openSettings(moduleWindow.id)}
							/>
						</div>
					{/if}
				</div>
				<div class="relative min-h-0 flex-1 overflow-hidden">
					{@render content?.(
						moduleWindow,
						moduleWindow.id === focusedId && !dialogLayer.has(moduleWindow.id),
						showToast,
						savesOf(moduleWindow)
					)}
					<ModuleToasts
						toasts={windowToasts.in(moduleWindow.id)}
						paused={dialogLayer.has(moduleWindow.id)}
						onclose={(toastId) => windowToasts.close(moduleWindow.id, toastId)}
						onfold={(toastId) => windowToasts.fold(moduleWindow.id, toastId)}
						onfit={(fits) => windowToasts.setFit(moduleWindow.id, fits)}
					/>
				</div>
				{#if declared && settingsOpenIn.has(moduleWindow.id)}
					{@const pageHeight = settingsPageHeight?.(moduleWindow)}
					{#snippet pageContent(settings: PageSettings)}
						{@render settingsPage?.(moduleWindow, settings)}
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
