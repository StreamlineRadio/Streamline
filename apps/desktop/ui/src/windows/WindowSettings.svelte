<script lang="ts">
	import { faRotateLeft } from '@fortawesome/free-solid-svg-icons';
	import { IconButton, Modal } from '@streamline/components';
	import { m } from '../paraglide/messages.js';
	import type { ShownSetting } from './window-settings';

	let {
		windowTitle,
		settings,
		onchange,
		onreset,
		onmakedefault,
		onuseforall,
		onclose
	}: {
		windowTitle: string;
		settings: ShownSetting[];
		onchange: (key: string, value: boolean) => Promise<unknown>;
		onreset: (key: string) => Promise<unknown>;
		onmakedefault: () => Promise<unknown>;
		onuseforall: () => Promise<unknown>;
		onclose: () => void;
	} = $props();

	let saveFailed = $state(false);
	// Rows keep a place for the mark and the reset button whether or not they show, so one that
	// comes or goes moves nothing. A dialog of shared settings only has no use for them.
	const hasWindowSettings = $derived(settings.some((setting) => !setting.shared));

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

	async function save(work: Promise<unknown>) {
		try {
			await work;
			saveFailed = false;
		} catch (err) {
			console.warn('cannot save the settings', err);
			saveFailed = true;
		}
	}

	// The reset button goes with the own value, so the focus moves to the switch of its row first.
	function reset(key: string, event: MouseEvent) {
		if (event.currentTarget instanceof Element) {
			event.currentTarget.closest('li')?.querySelector('input')?.focus();
		}
		return save(onreset(key));
	}

	const focusOnShow = (input: HTMLInputElement) => input.focus();
</script>

<Modal
	title={m.window_settings()}
	eyebrow={windowTitle}
	width="34rem"
	onClose={onclose}
	actions={hasWindowSettings ? defaultButtons : undefined}
>
	<ul class="flex flex-col gap-3">
		{#each settings as setting, index (setting.key)}
			<li class="flex items-start gap-3">
				{#if hasWindowSettings}
					<span class="mt-1.5 h-2 w-2 shrink-0">
						{#if setting.own}
							<span
								class="block size-2 rounded-full bg-secondary-500"
								role="img"
								aria-label={m.window_settings_own_value()}
								title={m.window_settings_own_value()}
							></span>
						{/if}
					</span>
				{/if}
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
					<span class="min-w-0 wrap-anywhere">{setting.label}</span>
				</label>
				{#if hasWindowSettings}
					<span class="-my-0.5 size-6 shrink-0">
						{#if setting.own}
							<IconButton
								icon={faRotateLeft}
								title={m.window_settings_reset({ setting: setting.label })}
								size="xs"
								onclick={(event) => reset(setting.key, event)}
							/>
						{/if}
					</span>
				{/if}
			</li>
		{/each}
	</ul>
	<p class="min-h-8 text-xs text-danger-300 select-text" role="alert">
		{saveFailed ? m.window_settings_save_failed() : ''}
	</p>
</Modal>

{#snippet defaultButtons()}
	<div class="flex min-w-0 flex-wrap justify-end gap-2">
		<button
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={() => save(onmakedefault())}
		>
			{m.window_settings_make_default()}
		</button>
		<button
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={() => save(onuseforall())}
		>
			{m.window_settings_use_for_all()}
		</button>
	</div>
{/snippet}
