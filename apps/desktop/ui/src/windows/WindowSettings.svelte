<script lang="ts">
	import { faRotateLeft } from '@fortawesome/free-solid-svg-icons';
	import { IconButton, Modal } from '@streamline/components';
	import type { Snippet } from 'svelte';
	import type { CommandError } from '../lib/bindings';
	import { m } from '../paraglide/messages.js';
	import SettingField from './SettingField.svelte';
	import {
		takes,
		type PageSettings,
		type SettingValue,
		type ShownSetting
	} from './window-settings';

	let {
		windowTitle,
		settings,
		page,
		onchange,
		onreset,
		onmakedefault,
		onuseforall,
		onclose
	}: {
		windowTitle: string;
		settings: ShownSetting[];
		/** What the module draws itself, below its settings. It has this height whatever is in it. */
		page?: { height: number; content: Snippet<[PageSettings]> };
		onchange: (key: string, value: SettingValue) => Promise<unknown>;
		/** These three are for settings that a window can have a value of its own for. */
		onreset?: (key: string) => Promise<unknown>;
		onmakedefault?: () => Promise<unknown>;
		onuseforall?: () => Promise<unknown>;
		onclose: () => void;
	} = $props();

	let saveFailed = $state(false);
	/** The page of the module says so. Closing the dialog would lose what the user did there. */
	let pageHasUnsaved = $state(false);
	let asksToClose = $state(false);
	let pageArea = $state<HTMLElement>();
	const shownInForm = $derived(
		settings.filter((setting) => setting.shared === 'app' || !setting.onPage)
	);
	// Rows keep a place for the mark and the reset button whether or not they show, so one that
	// comes or goes moves nothing. A dialog of shared settings only has no use for them.
	const hasWindowSettings = $derived(settings.some((setting) => !setting.shared));
	const hasRowsOfWindow = $derived(shownInForm.some((setting) => !setting.shared));

	const pageSettings: PageSettings = {
		get values() {
			return Object.fromEntries(settings.map(({ key, value }) => [key, value]));
		},
		async save(key, value) {
			const setting = settings.find((candidate) => candidate.key === key);
			if (!setting || !takes(setting, value)) {
				const problem = `the manifest has no setting "${key}" that takes this value`;
				throw { kind: 'wrongPayload', problem } satisfies CommandError;
			}
			if (!(await save(onchange(key, value)))) throw new Error('the setting is not saved');
		},
		setUnsaved: (unsaved) => (pageHasUnsaved = unsaved),
		close
	};

	/** Whether the save worked. */
	async function save(work?: Promise<unknown>) {
		try {
			await work;
			saveFailed = false;
			return true;
		} catch (err) {
			console.warn('cannot save the settings', err);
			saveFailed = true;
			return false;
		}
	}

	// The switch shows the value the window has now, not the one it had when it was clicked: saves
	// that overlap change that value while this one waits.
	async function change(key: string, input: HTMLInputElement) {
		if (await save(onchange(key, input.checked))) return;
		const current = settings.find((candidate) => candidate.key === key);
		if (current) input.checked = current.value === true;
	}

	// The reset button goes with the own value, so the focus moves to the control of its row first.
	function reset(key: string, event: MouseEvent) {
		if (event.currentTarget instanceof Element) {
			event.currentTarget.closest('li')?.querySelector<HTMLElement>('input, select')?.focus();
		}
		return save(onreset?.(key));
	}

	const pageFrame = () => pageArea?.querySelector('iframe');

	// Both buttons take what the window has, which is not what a field with a wrong entry shows. So
	// they wait, and that field gets the focus. The page of the module can have such a field too.
	function unlessWrong(event: MouseEvent, action?: () => Promise<unknown>) {
		if (!(event.currentTarget instanceof Element)) return;
		const wrong =
			event.currentTarget
				.closest('[role="dialog"]')
				?.querySelector<HTMLElement>('[aria-invalid="true"]') ??
			(pageHasUnsaved ? pageFrame() : undefined);
		if (wrong) wrong.focus();
		else void save(action?.());
	}

	let hearsKey = false;
	/** The key moves the focus right after this. */
	function hearKey() {
		hearsKey = true;
		setTimeout(() => (hearsKey = false));
	}

	/**
	 * The place after the page, where Tab comes out of it. The dialog hears nothing of a key in a
	 * frame, so without this the focus would go on to what is behind the dialog. With a key that it
	 * does hear, the user comes from the other side and goes into the page. The event doesn't tell:
	 * for WebKitGTK the focus often comes from what had it before the page.
	 */
	function passPage(event: FocusEvent) {
		const place = event.currentTarget as HTMLElement;
		const dialog = place.closest<HTMLElement>('[role="dialog"]');
		if (!dialog) return;
		const frame = pageFrame();
		if (hearsKey) {
			(frame ?? pageArea?.querySelector('button'))?.focus();
		} else {
			const buttons = Array.from(dialog.querySelectorAll('button'));
			const isNext = (button: HTMLElement) =>
				place.compareDocumentPosition(button) & Node.DOCUMENT_POSITION_FOLLOWING;
			(buttons.find(isNext) ?? buttons[0])?.focus();
		}
		// There was nothing to focus, as while the page loads.
		if (document.activeElement === place) dialog.focus();
	}

	function close() {
		if (pageHasUnsaved) asksToClose = true;
		else onclose();
	}

	const focusOnShow = (control: HTMLElement) => control.focus();
</script>

<svelte:window onkeydowncapture={hearKey} />

<Modal
	title={m.window_settings()}
	eyebrow={windowTitle}
	width="34rem"
	onClose={close}
	actions={hasWindowSettings ? defaultButtons : undefined}
>
	<ul class="flex flex-col gap-3 empty:hidden">
		{#each shownInForm as setting, index (setting.key)}
			<li class="flex items-start gap-3">
				{#if hasRowsOfWindow}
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
				{#if setting.kind === 'number' || setting.kind === 'choice' || setting.kind === 'text'}
					<SettingField
						{setting}
						onchange={(value) => save(onchange(setting.key, value))}
						focusOnShow={index === 0 ? focusOnShow : undefined}
					/>
				{:else}
					<!-- `relative` keeps the hidden input here, so the dialog scrolls to it when it gets the focus. -->
					<label
						class="relative flex min-w-0 flex-1 cursor-pointer items-start gap-2 text-primary-100"
					>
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
				{/if}
				{#if hasRowsOfWindow}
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
	{#if page}
		<div>
			<div
				bind:this={pageArea}
				class="relative box-content overflow-hidden rounded border border-primary-800"
				style:height="{page.height}px"
			>
				{@render page.content(pageSettings)}
			</div>
			<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
			<span tabindex="0" onfocus={passPage}></span>
		</div>
	{/if}
	<p class="min-h-8 text-xs text-danger-300 select-text" role="alert">
		{saveFailed ? m.window_settings_save_failed() : ''}
	</p>
</Modal>

{#if asksToClose}
	<Modal
		title={m.window_settings_unsaved_title()}
		eyebrow={windowTitle}
		width="24rem"
		onClose={() => (asksToClose = false)}
	>
		<p class="text-primary-100">{m.window_settings_unsaved_message()}</p>
		{#snippet actions()}
			<div class="flex min-w-0 flex-wrap justify-end gap-2">
				<button
					type="button"
					class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
					onclick={() => (asksToClose = false)}
				>
					{m.window_settings_keep_editing()}
				</button>
				<button
					type="button"
					class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
					onclick={onclose}
				>
					{m.window_settings_close_anyway()}
				</button>
			</div>
		{/snippet}
	</Modal>
{/if}

{#snippet defaultButtons()}
	<!-- They are for once in a while, and at a small size they take two lines. -->
	<div class="flex min-w-0 flex-wrap justify-end gap-2" data-scrolls-along>
		<button
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={(event) => unlessWrong(event, onmakedefault)}
		>
			{m.window_settings_make_default()}
		</button>
		<button
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={(event) => unlessWrong(event, onuseforall)}
		>
			{m.window_settings_use_for_all()}
		</button>
	</div>
{/snippet}
