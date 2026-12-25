<script lang="ts">
	import { commands, type ModuleState, type StopReason } from '../lib/bindings';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';
	import ModuleFrame from './ModuleFrame.svelte';

	/** The web UI of a module that is not part of the app, or why there is none. */
	let {
		windowId,
		moduleId,
		store,
		resizable = false
	}: { windowId: string; moduleId: string; store: HostStore; resizable?: boolean } = $props();

	const moduleState = $derived(
		store.state(windowId, 'streamline:module@1') as ModuleState | undefined
	);

	const stoppedMessages: Record<StopReason, () => string> = {
		crashed: m.module_crashed,
		hung: m.module_hung,
		changed: m.module_changed,
		failed: m.module_load_failed,
		untested: m.module_untested,
		notInstalled: m.module_not_installed
	};

	function loadAgain() {
		commands
			.moduleLoadAgain(windowId)
			.catch((err) => console.warn('cannot load the module again', err));
	}
</script>

{#if moduleState?.status === 'stopped'}
	<div class="absolute inset-0 flex overflow-auto p-4">
		<div class="m-auto flex flex-col items-center gap-3 text-center text-sm">
			<p role="status" class="text-primary-300">
				{stoppedMessages[moduleState.stopReason ?? 'failed']()}
			</p>
			{#if moduleState.stopReason !== 'notInstalled'}
				<button
					type="button"
					class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
					onclick={loadAgain}
				>
					{m.module_load_again()}
				</button>
			{/if}
		</div>
	</div>
{:else}
	<ModuleFrame {moduleId} {resizable} isRunning={moduleState?.status === 'running'} />
{/if}
