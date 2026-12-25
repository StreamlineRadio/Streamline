<script lang="ts">
	import { commands, type ModuleState, type StopReason } from '../lib/bindings';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';
	import { getLocale } from '../paraglide/runtime.js';
	import ModuleFrame from './ModuleFrame.svelte';

	/**
	 * The web UI of a module that is not part of the app, or why there is none. The window of a
	 * module that is not installed stays as its placeholder, with its name and id.
	 */
	let {
		windowId,
		moduleId,
		store,
		resizable = false
	}: { windowId: string; moduleId: string; store: HostStore; resizable?: boolean } = $props();

	const messageId = $props.id();
	const moduleState = $derived(
		store.state(windowId, 'streamline:module@1') as ModuleState | undefined
	);
	const name = $derived(moduleState?.name?.[getLocale()] ?? moduleState?.name?.en);

	const stoppedMessages: Record<Exclude<StopReason, 'notInstalled'>, () => string> = {
		crashed: m.module_crashed,
		hung: m.module_hung,
		flooded: m.module_flooded,
		suspected: m.module_suspected,
		changed: m.module_changed,
		failed: m.module_load_failed,
		untested: m.module_untested
	};

	function loadAgain() {
		commands
			.moduleLoadAgain(windowId)
			.catch((err) => console.warn('cannot load the module again', err));
	}
</script>

{#if moduleState?.stopReason === 'notInstalled'}
	<!-- In the tab order although it does nothing: the keyboard then brings its window to the front,
	and scrolls it with the arrows when the window is small. -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
	<div
		role="group"
		aria-labelledby={messageId}
		tabindex="0"
		class="absolute inset-0 flex overflow-auto p-4 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none focus-visible:ring-inset"
	>
		<div
			role="status"
			class="m-auto flex max-w-full flex-col gap-2 text-center text-sm select-text"
		>
			<p id={messageId} class="text-primary-300">{m.module_not_installed()}</p>
			{#if name}
				<p class="wrap-anywhere text-primary-100">{name}</p>
			{/if}
			<p class="font-mono text-xs break-all text-primary-300" translate="no">{moduleId}</p>
		</div>
	</div>
{:else if moduleState?.status === 'stopped'}
	<div class="absolute inset-0 flex px-4 py-3">
		<div class="m-auto flex max-h-full flex-col items-center gap-3 text-center text-sm">
			<!-- In the tab order so that the arrows can scroll it when the window is small. -->
			<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
			<p
				role="status"
				tabindex="0"
				class="min-h-0 overflow-y-auto text-primary-300 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none focus-visible:ring-inset [&::-webkit-scrollbar]:w-2 [&::-webkit-scrollbar-thumb]:rounded [&::-webkit-scrollbar-thumb]:bg-primary-600"
			>
				{stoppedMessages[moduleState.stopReason ?? 'failed']()}
			</p>
			<button
				type="button"
				class="shrink-0 rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
				onclick={loadAgain}
			>
				{m.module_load_again()}
			</button>
		</div>
	</div>
{:else}
	<ModuleFrame {windowId} {moduleId} {resizable} run={moduleState?.run ?? null} />
{/if}
