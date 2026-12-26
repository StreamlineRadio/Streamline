<script lang="ts" module>
	/** From the start of the app on, because the tap that opens the dialog counts too. */
	let worksByTouch = false;
	window.addEventListener(
		'pointerdown',
		({ pointerType }) => (worksByTouch = pointerType === 'touch'),
		true
	);
</script>

<script lang="ts">
	import { faRotateLeft } from '@fortawesome/free-solid-svg-icons';
	import { IconButton, Modal } from '@streamline/components';
	import { flushSync, type Snippet } from 'svelte';
	import type { Attachment } from 'svelte/attachments';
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
	let pageIsMissing = $state(false);
	let pageIsClosed = $state(false);
	const isGone = $derived(pageIsMissing || pageIsClosed);
	const hasUnsaved = $derived(pageHasUnsaved && !isGone);
	const isOnPage = (setting: ShownSetting) => setting.shared !== 'app' && setting.onPage === true;
	const shownInForm = $derived(settings.filter((setting) => !isOnPage(setting)));
	const shownOnPage = $derived(settings.filter(isOnPage));
	const inPlaceOfPage = $derived(isGone ? shownOnPage : []);
	// Rows keep a place for the mark and the reset button whether or not they show, so one that
	// comes or goes moves nothing. A dialog of shared settings only has no use for them.
	const hasWindowSettings = $derived(settings.some((setting) => !setting.shared));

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
		setMissing: (missing) => (pageIsMissing = missing),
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

	// Both buttons take what the window has, which is not what a field with a wrong entry shows. So
	// they wait, and that field gets the focus. The page of the module can have such a field too.
	function unlessWrong(event: MouseEvent, action?: () => Promise<unknown>) {
		if (!(event.currentTarget instanceof Element)) return;
		const wrong =
			event.currentTarget
				.closest('[role="dialog"]')
				?.querySelector<HTMLElement>('[aria-invalid="true"]') ??
			(hasUnsaved ? pageArea?.querySelector('iframe') : undefined);
		if (wrong) focusOn(wrong);
		else void save(action?.());
	}

	/** WebKitGTK names Shift+Tab `Unidentified`, so the key's place on the keyboard counts too. */
	let tabHeard: KeyboardEvent | undefined;
	let pointerIsOnPage = false;

	/** The browser moves the focus right after the key. */
	function hearTab(event: KeyboardEvent) {
		if (event.key !== 'Tab' && event.code !== 'Tab') return;
		tabHeard = event;
		setTimeout(() => {
			if (tabHeard === event) tabHeard = undefined;
		});
	}

	let isMovingFocus = false;
	function focusOn(control: HTMLElement) {
		isMovingFocus = true;
		control.focus();
		isMovingFocus = false;
	}

	/**
	 * The place after the page, where Tab comes out of it. The dialog hears nothing of a key in a
	 * frame, so without this the focus would go on to what is behind the dialog. It does hear a
	 * Shift+Tab from the other side, which goes back into the page. The event doesn't tell: for
	 * WebKitGTK the focus often comes from what had it before the page.
	 */
	function passPage(event: FocusEvent) {
		const place = event.currentTarget as HTMLElement;
		const dialog = place.closest<HTMLElement>('[role="dialog"]');
		if (!dialog) return;
		const controls = Array.from(
			dialog.querySelectorAll<HTMLElement>('button, input, select, iframe')
		);
		const next = controls.findIndex(
			(control) => place.compareDocumentPosition(control) & Node.DOCUMENT_POSITION_FOLLOWING
		);
		const before = next === -1 ? controls : controls.slice(0, next);
		const after = next === -1 ? controls : controls.slice(next);
		// One that doesn't show, such as a page that loads, doesn't take the focus.
		(tabHeard?.shiftKey ? before.reverse() : after).some((control) => {
			focusOn(control);
			return document.activeElement === control;
		});
	}

	/** More than this in a second, and the page has it for longer than the user. */
	const MOST_TIMES_TAKEN = 5;
	let timesTaken: number[] = [];
	let focusCheck: ReturnType<typeof setTimeout> | undefined;

	/**
	 * A page in a frame can call `focus()` whenever it wants, and the webview allows that once the
	 * user has pressed in it. The keyboard would then be of the page while the user works in the
	 * dialog, or answers whether to close it. Nothing on the frame prevents it, not even `inert`, so
	 * the focus goes back to where it was, and a page that goes on is closed. The app doesn't hear a
	 * press in a frame, but it does know where the pointer is. It knows nothing of a touch there.
	 */
	function keepFocus({ target }: FocusEvent) {
		clearTimeout(focusCheck);
		const isByUser = !asksToClose && (tabHeard || pointerIsOnPage || worksByTouch);
		if (!(target instanceof HTMLElement) || isMovingFocus || isByUser) return;
		focusCheck = setTimeout(() => {
			const frame = pageArea?.querySelector('iframe');
			if (!frame || document.activeElement !== frame || !target.isConnected) return;
			const now = Date.now();
			timesTaken = [...timesTaken.filter((time) => now - time < 1000), now];
			if (timesTaken.length > MOST_TIMES_TAKEN) {
				console.warn('the page of a module kept taking the focus from its settings dialog');
				flushSync(() => (pageIsClosed = true));
			}
			target.focus();
		});
	}

	function close() {
		if (hasUnsaved) asksToClose = true;
		else onclose();
	}

	const focusOnShow = (control: HTMLElement) => control.focus();
</script>

<svelte:window onkeydowncapture={hearTab} onfocusoutcapture={page && keepFocus} />

<Modal
	title={m.window_settings()}
	eyebrow={windowTitle}
	width="34rem"
	onClose={close}
	actions={hasWindowSettings ? defaultButtons : undefined}
>
	{@render form(shownInForm, focusOnShow)}
	{#if page}
		<div>
			<!-- It takes the focus when it has all settings, or the dialog would open on one of the buttons,
			where Enter changes the default. -->
			<div
				bind:this={pageArea}
				role="group"
				aria-label={windowTitle}
				tabindex="-1"
				class={[
					'relative box-content rounded border border-primary-800 focus:outline-none',
					inPlaceOfPage.length > 0 ? 'overflow-y-auto' : 'overflow-hidden'
				]}
				style:height="{page.height}px"
				onpointerenter={() => (pointerIsOnPage = true)}
				onpointerleave={() => (pointerIsOnPage = false)}
				{@attach shownInForm.length === 0 ? focusOnShow : undefined}
			>
				<div class={['relative', inPlaceOfPage.length === 0 && 'h-full']}>
					{#if pageIsClosed}
						<p
							role="status"
							class="flex h-full items-center justify-center p-4 text-center text-sm text-primary-300"
						>
							{m.window_settings_page_closed()}
						</p>
					{:else}
						{@render page.content(pageSettings)}
					{/if}
				</div>
				{#if inPlaceOfPage.length > 0}
					<div class="px-3 pb-3">{@render form(inPlaceOfPage)}</div>
				{/if}
			</div>
			<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
			<span tabindex="0" onfocus={passPage}></span>
		</div>
	{/if}
	<p class="min-h-8 text-xs text-danger-300 select-text" role="alert">
		{saveFailed ? m.window_settings_save_failed() : ''}
	</p>
</Modal>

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
						{setting}
						onchange={(value) => save(onchange(setting.key, value))}
						focusOnShow={index === 0 ? focusFirst : undefined}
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
							{@attach index === 0 ? focusFirst : undefined}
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
{/snippet}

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
