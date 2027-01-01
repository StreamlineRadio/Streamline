<script lang="ts">
	import { faChevronDown, faRotateLeft } from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { ContextMenu, IconButton } from '@streamline/components';
	import type { Snippet } from 'svelte';
	import type { Attachment } from 'svelte/attachments';
	import type { CommandError } from '../lib/bindings';
	import Switch from '../lib/Switch.svelte';
	import { m } from '../paraglide/messages.js';
	import type { PageInDialog } from './page-in-dialog';
	import PageDialog from './PageDialog.svelte';
	import SettingField from './SettingField.svelte';
	import {
		changesOf,
		isOnPage,
		takes,
		withChanges,
		type PageSettings,
		type SettingChanges,
		type SettingValue,
		type ShownSetting
	} from './window-settings';

	let {
		windowTitle,
		settings,
		page,
		onsave,
		onmakedefault,
		onclose
	}: {
		windowTitle: string;
		/** As they are saved. */
		settings: ShownSetting[];
		/** What the module draws itself, below its settings. It has this height whatever is in it. */
		page?: { height: number; content: Snippet<[PageSettings]> };
		onsave: (changes: SettingChanges) => Promise<unknown>;
		/**
		 * Makes what the window has the default, for every window when it says so. Gives how many
		 * windows have that default then. For settings that a window can have a value of its own for.
		 */
		onmakedefault?: (everyWindow: boolean) => Promise<number>;
		onclose: () => void;
	} = $props();

	/** What the user changed here, also on the page of the module. Only Save takes it further. */
	let allChanges = $state.raw<SettingChanges>({});
	const changes = $derived(changesOf(settings, allChanges));
	/** What the save that is under way has. */
	let saving: SettingChanges = {};
	let isBusy = $state(false);
	let saveFailed = $state(false);
	/** For how many windows the values were just made the default. */
	let usedFor = $state<number>();
	let menuAt = $state<{ x: number; y: number; yAbove: number }>();
	let menuWasOpen = false;
	let dialog = $state<PageDialog>();
	let saveButton: HTMLButtonElement;
	const fields: Record<string, SettingField | undefined> = {};
	let beforeSave: (() => Promise<unknown>) | undefined;

	const changed = $derived(withChanges(settings, changes));
	const shownInForm = $derived(changed.filter((setting) => !isOnPage(setting)));
	const shownOnPage = $derived(changed.filter(isOnPage));
	// Rows keep a place for the mark and the reset button whether or not they show, so one that
	// comes or goes moves nothing. A dialog of shared settings only has no use for them.
	const hasWindowSettings = $derived(settings.some((setting) => !setting.shared));

	/** For the page of the module, which only knows values that the manifest allows. */
	const values = $derived(
		Object.fromEntries(
			changed.map((setting, index) => [
				setting.key,
				takes(setting, setting.value) ? setting.value : settings[index].value
			])
		)
	);

	const withSettings = (inDialog: PageInDialog): PageSettings => ({
		...inDialog,
		get values() {
			return values;
		},
		save(key, value) {
			const setting = settings.find((candidate) => candidate.key === key);
			if (!setting || !takes(setting, value)) {
				const problem = `the manifest has no setting "${key}" that takes this value`;
				throw { kind: 'wrongPayload', problem } satisfies CommandError;
			}
			change(key, value);
		},
		beforeSave: (work) => (beforeSave = work)
	});

	/**
	 * `undefined` goes back to the default. What is as it was saved is no change any more, unless the
	 * save of it is still under way: that can fail.
	 */
	function change(key: string, value: SettingValue | undefined) {
		fields[key]?.dropEntry();
		const shown = changed.find((setting) => setting.key === key);
		// Also for a page that saves what it just heard, which would go on forever.
		if (value === undefined ? !shown?.own : value === shown?.value) return;
		saveFailed = false;
		usedFor = undefined;
		const saved = settings.find((setting) => setting.key === key);
		const isAsSaved = value === undefined ? !saved?.own : value === saved?.value;
		const isNoChange = isAsSaved && !Object.hasOwn(saving, key);
		const others = Object.entries(changes).filter(([other]) => other !== key);
		allChanges = Object.fromEntries(isNoChange ? others : [...others, [key, value]]);
	}

	// The reset button goes with the own value, so the focus moves to the control of its row first.
	function reset(key: string, event: MouseEvent) {
		if (event.currentTarget instanceof Element) {
			event.currentTarget.closest('li')?.querySelector<HTMLElement>('input, select')?.focus();
		}
		change(key, undefined);
	}

	/** An entry that is wrong isn't one of the changes. Returns whether there is one. */
	function focusWrongEntry() {
		const wrong = saveButton
			.closest('[role="dialog"]')
			?.querySelector<HTMLElement>('[aria-invalid="true"]');
		wrong?.focus();
		return Boolean(wrong) || Boolean(dialog?.focusUnsaved());
	}

	async function saveChanges() {
		const saved = (saving = changes);
		try {
			if (Object.keys(saved).length > 0) await onsave(saved);
		} finally {
			saving = {};
		}
		allChanges = Object.fromEntries(
			Object.entries(changes).filter(
				([key, value]) => !Object.hasOwn(saved, key) || saved[key] !== value
			)
		);
	}

	/** What the user did while the save was under way isn't in it. */
	const hasMoreToSave = () =>
		Object.keys(changes).length > 0 ||
		Object.values(fields).some((field) => field?.hasEntry()) ||
		dialog?.pageIsUnsaved();

	/** One at a time, and not on a wrong entry. Returns whether it is done. */
	async function attempt(work: () => Promise<unknown>) {
		if (isBusy) return false;
		isBusy = true;
		saveFailed = false;
		usedFor = undefined;
		try {
			await beforeSave?.();
			if (focusWrongEntry()) return false;
			await work();
			return true;
		} catch (err) {
			console.warn('cannot save the settings', err);
			saveFailed = true;
			return false;
		} finally {
			isBusy = false;
		}
	}

	async function save() {
		if ((await attempt(saveChanges)) && !hasMoreToSave()) onclose();
	}

	const useAsDefault = (everyWindow: boolean) =>
		attempt(async () => {
			await saveChanges();
			usedFor = await onmakedefault?.(everyWindow);
		});

	// A save that is under way can't be undone, so the dialog stays until it is done.
	function cancel() {
		if (!isBusy) onclose();
	}

	/** The press that closes the menu is on its way to the button, and must not open it again. */
	function toggleMenu({ currentTarget }: MouseEvent & { currentTarget: HTMLElement }) {
		if (!menuWasOpen) {
			// WebKit on macOS doesn't do that for a press, and the menu gives the focus back to what had it.
			currentTarget.focus();
			const { left, top, bottom } = currentTarget.getBoundingClientRect();
			menuAt = { x: left, y: bottom + 4, yAbove: top - 4 };
		}
		menuWasOpen = false;
	}

	const focusOnShow = (control: HTMLElement) => control.focus();
</script>

<PageDialog
	bind:this={dialog}
	title={m.window_settings()}
	eyebrow={windowTitle}
	{windowTitle}
	width="38rem"
	page={page && { height: page.height, content: pageContent }}
	above={shownInForm.length > 0 ? settingsInForm : undefined}
	inPlaceOfPage={shownOnPage.length > 0 ? settingsOfPage : undefined}
	{actions}
	dropsUnsaved
	onclose={cancel}
/>

{#snippet settingsInForm()}
	{@render form(shownInForm, focusOnShow)}
{/snippet}

{#snippet settingsOfPage()}
	{@render form(shownOnPage)}
{/snippet}

{#snippet pageContent(inDialog: PageInDialog)}
	{@const pageSettings = withSettings(inDialog)}
	{@render page?.content(pageSettings)}
{/snippet}

{#snippet form(shown: ShownSetting[], focusFirst?: Attachment<HTMLElement>)}
	{@const hasRowsOfWindow = shown.some((setting) => !setting.shared)}
	<ul class="flex flex-col gap-3 empty:hidden">
		{#each shown as setting, index (setting.key)}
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
						bind:this={fields[setting.key]}
						{setting}
						onchange={(value) => change(setting.key, value)}
						focusOnShow={index === 0 ? focusFirst : undefined}
					/>
				{:else}
					<Switch
						class="flex-1"
						label={setting.label}
						checked={setting.value}
						onchange={(event) => change(setting.key, event.currentTarget.checked)}
						{@attach index === 0 ? focusFirst : undefined}
					/>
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
{/snippet}

{#snippet actions()}
	<div
		class="flex min-w-0 flex-1 flex-wrap items-center justify-end gap-2 text-xs"
		data-scrolls-along
	>
		{#if hasWindowSettings}
			<button
				type="button"
				aria-haspopup="menu"
				aria-expanded={menuAt !== undefined}
				class="mr-auto flex items-center gap-2 rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 transition-colors hover:border-primary-600 hover:bg-primary-700"
				onpointerdown={() => (menuWasOpen = menuAt !== undefined)}
				onclick={toggleMenu}
			>
				{m.window_settings_use_as_default()}
				<FontAwesomeIcon icon={faChevronDown} class="text-[0.6rem]" />
			</button>
		{/if}
		<!-- Both have their place from the start, so one that comes moves nothing. -->
		<div
			data-slot="message"
			class="grid h-8 min-w-0 flex-[1_1_8rem] items-center overflow-hidden *:[grid-area:1/1]"
		>
			<p role="status" class="text-primary-200">
				{usedFor === undefined ? '' : m.window_settings_used_for({ count: usedFor })}
			</p>
			<p role="alert" class="text-danger-300 select-text">
				{saveFailed ? m.window_settings_save_failed() : ''}
			</p>
		</div>
		<div class="flex gap-2">
			<button
				type="button"
				aria-disabled={isBusy}
				class="rounded border border-primary-700 bg-primary-800 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-100 uppercase transition-colors hover:border-primary-600 hover:bg-primary-700 aria-disabled:opacity-50"
				onclick={cancel}
			>
				{m.window_settings_cancel()}
			</button>
			<button
				bind:this={saveButton}
				type="button"
				aria-disabled={isBusy}
				class="rounded border border-secondary-600 bg-secondary-700 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-50 uppercase transition-colors hover:border-secondary-500 hover:bg-secondary-600 aria-disabled:opacity-50"
				onclick={save}
			>
				{m.window_settings_save()}
			</button>
		</div>
	</div>
	{#if menuAt}
		<ContextMenu
			items={[
				{ label: m.window_settings_for_new_windows(), onselect: () => useAsDefault(false) },
				{ label: m.window_settings_for_all_windows(), onselect: () => useAsDefault(true) }
			]}
			label={m.window_settings_use_as_default()}
			{...menuAt}
			onClose={() => (menuAt = undefined)}
		/>
	{/if}
{/snippet}
