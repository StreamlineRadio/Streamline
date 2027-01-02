<script lang="ts">
	import type { ShowToast } from '@streamline/components';
	import { getWindowDialogs } from '@streamline/components/internal';
	import { untrack } from 'svelte';
	import { commands, type ModuleState, type StopReason } from '../lib/bindings';
	import { inLanguageOfApp } from '../lib/in-language';
	import { orLast } from '../lib/last-state';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';
	import type { PageSettings } from '../windows/window-settings';
	import ModuleDialog from './ModuleDialog.svelte';
	import ModuleFrame from './ModuleFrame.svelte';
	import { PageDialogs } from './page-dialogs.svelte';

	/**
	 * The web UI of a module that is not part of the app, or why there is none. The window of a
	 * module that is not installed stays as its placeholder, with its name and id, and so does that
	 * of one that other modules keep from running. With `settings` it is the page of the module in its
	 * settings dialog.
	 */
	let {
		windowId,
		moduleId,
		store,
		showToast,
		settings,
		onremove,
		resizable = false
	}: {
		windowId: string;
		moduleId: string;
		store: HostStore;
		showToast?: ShowToast;
		settings?: PageSettings;
		/** Asks to remove the plugin, which a window that shows no page has a button for. */
		onremove?: () => void;
		resizable?: boolean;
	} = $props();

	const messageId = $props.id();
	/** Those that the page opens. Here and not in the frame, which can come and go. */
	const dialogs = new PageDialogs(
		untrack(() => windowId),
		getWindowDialogs()
	);
	const moduleState = $derived.by(
		orLast(() => store.state(windowId, 'streamline:module@1') as ModuleState | undefined)
	);
	const name = $derived(moduleState?.name && inLanguageOfApp(moduleState.name));

	const stoppedMessages: Record<
		StopReason,
		(names: { interface: string; module: string }) => string
	> = {
		crashed: m.module_crashed,
		hung: m.module_hung,
		flooded: m.module_flooded,
		suspected: m.module_suspected,
		changed: m.module_changed,
		failed: m.module_load_failed,
		untested: m.module_untested,
		notInstalled: m.module_not_installed,
		interfaceMissing: m.module_interface_missing,
		interfaceClash: m.module_interface_clash,
		appTooOld: m.module_app_too_old
	};
	/** Loading it again is no use then. It starts by itself once this is over. */
	const placeholderReasons: StopReason[] = [
		'notInstalled',
		'interfaceMissing',
		'interfaceClash',
		'appTooOld'
	];

	const stopReason = $derived(
		moduleState?.status === 'stopped' ? (moduleState.stopReason ?? 'failed') : null
	);
	const message = $derived(
		stopReason &&
			stoppedMessages[stopReason]({
				interface: moduleState?.interface ?? '',
				module: moduleState?.otherModule ?? ''
			})
	);

	/** The settings dialog may show a form below the message, so there it takes the room it needs. */
	const messagePlace = $derived(settings ? 'h-full' : 'absolute inset-0');

	// Without a reason there is a frame, which tells it itself.
	$effect(() => {
		if (stopReason) settings?.setMissing(true);
	});

	function loadAgain() {
		commands
			.moduleLoadAgain(windowId)
			.catch((err) => console.warn('cannot load the module again', err));
	}

	function pickPlugin() {
		commands
			.pluginInstallPick()
			.catch((err) => console.warn('cannot let the user pick a plugin', err));
	}
</script>

{#snippet button(label: string, onclick: () => void)}
	<button
		type="button"
		class="shrink-0 rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none cramped:flex-1 cramped:px-1 cramped:py-1 cramped:text-xs"
		{onclick}
	>
		{label}
	</button>
{/snippet}

{#if stopReason && placeholderReasons.includes(stopReason)}
	<!-- In the tab order although it does nothing: the keyboard then brings its window to the front,
	and scrolls it with the arrows when the window is small. -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
	<div
		role="group"
		aria-labelledby={messageId}
		tabindex="0"
		class={[
			'flex overflow-auto p-4 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none focus-visible:ring-inset',
			messagePlace
		]}
	>
		<div class="m-auto flex max-w-full flex-col items-center gap-3 text-center text-sm">
			<div role="status" class="flex max-w-full flex-col gap-2 select-text">
				<p id={messageId} class="wrap-anywhere text-primary-300">{message}</p>
				{#if stopReason === 'notInstalled'}
					{#if name}
						<p class="wrap-anywhere text-primary-100">{name}</p>
					{/if}
					<p class="font-mono text-xs break-all text-primary-300" translate="no">{moduleId}</p>
				{/if}
			</div>
			{#if stopReason === 'notInstalled'}
				{@render button(m.plugin_install_menu(), pickPlugin)}
			{:else if onremove}
				{@render button(m.plugin_remove_ask(), onremove)}
			{/if}
		</div>
	</div>
{:else if stopReason}
	<div
		class={[
			'flex',
			messagePlace,
			settings ? 'overflow-auto p-4' : '[container-type:size] px-4 py-3'
		]}
	>
		<div
			class="m-auto flex max-h-full flex-col items-center gap-3 text-center text-sm cramped:gap-2"
		>
			<!-- In the tab order so that the arrows can scroll it when the window is small. -->
			<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
			<p
				role="status"
				tabindex={settings ? undefined : 0}
				class="min-h-0 overflow-y-auto text-primary-300 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none focus-visible:ring-inset [&::-webkit-scrollbar]:w-2 [&::-webkit-scrollbar-thumb]:rounded [&::-webkit-scrollbar-thumb]:bg-primary-600"
			>
				{message}
			</p>
			<div class="flex flex-wrap justify-center gap-2 cramped:w-full cramped:flex-nowrap">
				{@render button(m.module_load_again(), loadAgain)}
				{#if onremove}
					{@render button(m.plugin_remove_ask(), onremove)}
				{/if}
			</div>
		</div>
	</div>
{:else}
	<ModuleFrame
		{windowId}
		{moduleId}
		{store}
		{showToast}
		{dialogs}
		{settings}
		{resizable}
		run={moduleState?.run ?? null}
		instanceId={moduleState?.instanceId ?? null}
	/>
{/if}
{#if dialogs.current}
	{#key dialogs.current}
		<ModuleDialog
			opened={dialogs.current}
			name={name ?? moduleId}
			{windowId}
			{moduleId}
			{store}
			run={moduleState?.run ?? null}
			instanceId={moduleState?.instanceId ?? null}
		/>
	{/key}
{/if}
