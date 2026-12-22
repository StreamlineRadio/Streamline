<script lang="ts">
	import { Modal } from '@streamline/components';
	import { m } from '../paraglide/messages.js';
	import type { WindowSetting } from './window-settings';

	let {
		windowTitle,
		settings,
		canApply,
		onchange,
		onapply,
		onclose
	}: {
		windowTitle: string;
		settings: WindowSetting[];
		canApply: boolean;
		onchange: (key: string, value: boolean) => Promise<unknown>;
		onapply: (keys: string[]) => Promise<unknown>;
		onclose: () => void;
	} = $props();

	const dialogId = $props.id();
	let saveFailed = $state(false);

	// The switch shows the value the window has now, not the one it had when it was clicked: saves
	// that overlap change that value while this one waits.
	async function change(key: string, input: HTMLInputElement) {
		try {
			await onchange(key, input.checked);
			saveFailed = false;
		} catch (err) {
			console.warn('cannot save the setting', err);
			const current = settings.find((candidate) => candidate.key === key);
			if (current) input.checked = current.value;
			saveFailed = true;
		}
	}

	async function apply(keys: string[]) {
		try {
			await onapply(keys);
			saveFailed = false;
		} catch (err) {
			console.warn('cannot apply the settings to the other windows', err);
			saveFailed = true;
		}
	}

	const focusOnShow = (input: HTMLInputElement) => input.focus();
</script>

<Modal
	title={m.window_settings()}
	eyebrow={windowTitle}
	width="34rem"
	onClose={onclose}
	actions={canApply ? applyAll : undefined}
>
	<ul class="flex flex-col gap-3">
		{#each settings as setting, index (setting.key)}
			<li class="flex items-start gap-3">
				<label class="flex min-w-0 flex-1 cursor-pointer items-start gap-2 text-primary-100">
					<input
						type="checkbox"
						role="switch"
						class="peer sr-only"
						checked={setting.value}
						onchange={(event) => change(setting.key, event.currentTarget)}
						{@attach index === 0 ? focusOnShow : undefined}
					/>
					<span
						class="relative mt-0.5 h-4 w-7 shrink-0 rounded-full bg-primary-400 transition-colors peer-checked:bg-secondary-600 peer-focus-visible:ring-2 peer-focus-visible:ring-secondary-300 after:absolute after:top-0.5 after:left-0.5 after:size-3 after:rounded-full after:bg-primary-950 after:transition-transform peer-checked:after:translate-x-3 peer-checked:after:bg-primary-50"
						aria-hidden="true"
					></span>
					<span id="{dialogId}-{setting.key}" class="min-w-0 wrap-anywhere">{setting.label}</span>
				</label>
				{#if canApply}
					<button
						type="button"
						class="max-w-44 shrink-0 rounded border border-primary-700 bg-primary-800 px-2 py-1 text-left text-xs text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
						aria-describedby="{dialogId}-{setting.key}"
						onclick={() => apply([setting.key])}
					>
						{m.window_settings_apply()}
					</button>
				{/if}
			</li>
		{/each}
	</ul>
	<p class="min-h-8 text-xs text-danger-300 select-text" role="alert">
		{saveFailed ? m.window_settings_save_failed() : ''}
	</p>
</Modal>

{#snippet applyAll()}
	<button
		type="button"
		class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
		onclick={() => apply(settings.map((setting) => setting.key))}
	>
		{m.window_settings_apply_all()}
	</button>
{/snippet}
