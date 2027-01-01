<script lang="ts">
	import { faFolderOpen, faGear, faTrash } from '@fortawesome/free-solid-svg-icons';
	import { IconButton } from '@streamline/components';
	import type { ListedModule_Serialize as ListedModule } from '../lib/bindings';
	import Switch from '../lib/Switch.svelte';
	import { isolated } from '../modules/shown-text';
	import { m } from '../paraglide/messages.js';
	import type { PluginList } from './plugin-list.svelte';
	import { canLoadAgain, stopMessages } from './stop-messages';

	/** A module in the list. Whatever happens to it, everything in the row stays where it is. */
	let {
		moduleId,
		name,
		version,
		listed,
		isInLayout,
		list,
		onopensettings,
		onopenfolder,
		onremove
	}: {
		moduleId: string;
		name: string;
		/** Not of a plugin that could not be read. */
		version: string | null;
		listed: ListedModule;
		/** Whether it has a window, which can be away now. */
		isInLayout: boolean;
		list: PluginList;
		/** Only of a plugin that has no window for its settings. */
		onopensettings?: () => void;
		/** Only of a plugin, as a module of Streamline has no folder of its own. */
		onopenfolder?: () => void;
		/** Only of a plugin. */
		onremove?: () => void;
	} = $props();

	const loadsAgain = $derived(!!listed.stop && canLoadAgain(listed.stop.reason));
	const showsWindows = $derived(!list.value(moduleId, 'hidden', listed.hidden));
	/** Hiding says nothing about a module that is off. */
	const cannotHide = $derived(!listed.enabled || list.isBusy(moduleId, 'hidden'));

	const status = $derived.by(() => {
		if (!listed.enabled) {
			return isInLayout && !listed.hidden ? m.plugins_off_windows() : m.plugins_off();
		}
		if (listed.stop) {
			const { reason, interface: named, otherModule, runsOn } = listed.stop;
			if (runsOn) return m.plugins_partly_stopped();
			return stopMessages[reason]({ interface: named ?? '', module: otherModule ?? '' });
		}
		if (listed.status === 'starting') return m.plugins_starting();
		if (!listed.hasWindows) return m.plugins_in_background();
		if (!isInLayout) return m.plugins_no_window_open();
		return listed.hidden ? m.plugins_hidden() : m.plugins_running();
	});

	let row = $state<HTMLElement>();
	let loadButton = $state<HTMLButtonElement>();

	// The button goes once the module starts, and would take the focus along.
	$effect(() => {
		if (!loadsAgain && document.activeElement === loadButton) {
			row?.querySelector('input')?.focus();
		}
	});

	/** A switch that waits for the app keeps the focus, and does nothing. */
	const unless = (isDisabled: boolean) => (event: MouseEvent) => {
		if (isDisabled) event.preventDefault();
	};
</script>

<li
	bind:this={row}
	class="@container rounded border border-primary-700 bg-primary-900 px-3 py-2 text-sm"
>
	<div
		class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 @max-md:grid-cols-1 @max-md:gap-y-1"
	>
		<h3 class="min-w-0 truncate font-semibold text-primary-100 select-text" title={name}>
			<bdi translate={listed.builtIn ? undefined : 'no'}>{name}</bdi>
		</h3>
		<!-- The maker is there for credits: the id is cut first, and has a line of its own in a narrow
		row. -->
		<p
			class="col-span-full flex items-baseline gap-x-3 text-xs text-primary-300 select-text @max-xs:min-h-8 @max-xs:flex-wrap @max-xs:content-start"
		>
			<span class="truncate font-mono @max-xs:basis-full" title={moduleId} translate="no">
				{moduleId}
			</span>
			{#if version}
				<span class="shrink-0">{m.plugins_version({ version })}</span>
			{/if}
			{#if listed.author}
				<span
					class="max-w-1/2 shrink-0 truncate @max-xs:max-w-3/5"
					title={listed.author}
					translate="no"
				>
					{m.plugins_author({ author: isolated(listed.author) })}
				</span>
			{/if}
		</p>
		<div
			class="flex items-center gap-x-4 gap-y-1 whitespace-nowrap @max-md:flex-wrap @md:col-start-2 @md:row-start-1"
		>
			<span data-control="enabled {moduleId}">
				<Switch
					label={m.plugins_on()}
					aria-label={m.plugins_on_of({ name })}
					checked={list.value(moduleId, 'enabled', listed.enabled)}
					aria-disabled={list.isBusy(moduleId, 'enabled') || undefined}
					onclick={unless(list.isBusy(moduleId, 'enabled'))}
					onchange={({ currentTarget }) => list.change(moduleId, 'enabled', currentTarget.checked)}
				/>
			</span>
			<span data-control="hidden {moduleId}" class={{ invisible: !listed.hasWindows }}>
				<Switch
					label={m.plugins_show_windows()}
					aria-label={m.plugins_show_windows_of({ name })}
					checked={showsWindows}
					aria-disabled={cannotHide || undefined}
					onclick={unless(cannotHide)}
					onchange={({ currentTarget }) => list.change(moduleId, 'hidden', !currentTarget.checked)}
				/>
			</span>
			<!-- Together, so a narrow row never has one of them on a line of its own. -->
			<span class="flex gap-2">
				<span class="size-6" data-control="settings {moduleId}">
					{#if onopensettings}
						<IconButton
							icon={faGear}
							size="xs"
							title={m.plugins_settings_of({ name: isolated(name) })}
							onclick={onopensettings}
						/>
					{/if}
				</span>
				<span class="size-6" data-control="folder {moduleId}">
					{#if onopenfolder}
						<IconButton
							icon={faFolderOpen}
							size="xs"
							title={m.plugins_open_folder_of({ name: isolated(name) })}
							onclick={onopenfolder}
						/>
					{/if}
				</span>
				<span class="size-6" data-control="remove {moduleId}">
					{#if onremove}
						<IconButton
							icon={faTrash}
							size="xs"
							destructive
							title={m.plugins_remove_of({ name: isolated(name) })}
							onclick={onremove}
						/>
					{/if}
				</span>
			</span>
		</div>
	</div>
	<div class="mt-1 flex items-start gap-3 @max-xs:flex-col @max-xs:gap-1">
		<!-- With room for the longest reason there is, which only a plugin can have: it has the name of
		another plugin or of an interface in it. -->
		<div
			role="status"
			class={[
				'min-w-0 flex-1 text-xs wrap-anywhere select-text @max-xs:w-full @max-xs:flex-none',
				listed.builtIn ? 'min-h-6.5 @max-md:min-h-8' : 'min-h-12 @max-md:min-h-16 @max-xs:min-h-28',
				listed.enabled && listed.stop ? 'text-warning-300' : 'text-primary-300'
			]}
		>
			{#if list.hasFailed(moduleId)}
				<p class="text-danger-300">{m.plugins_change_failed()}</p>
			{:else}
				<p>{status}</p>
			{/if}
		</div>
		<!-- Once the button is gone, the second press of a double-click would take the focus to the dialog. -->
		<div
			role="presentation"
			class="shrink-0"
			onmousedown={(event) => {
				if (!loadsAgain) event.preventDefault();
			}}
		>
			<button
				bind:this={loadButton}
				type="button"
				class={[
					'rounded border border-primary-700 bg-primary-800 px-2 py-1 text-xs text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none',
					{ invisible: !loadsAgain }
				]}
				aria-label={m.plugins_load_again_of({ name })}
				data-control="load {moduleId}"
				onclick={() => list.loadAgain(moduleId)}
			>
				{m.module_load_again()}
			</button>
		</div>
	</div>
</li>
