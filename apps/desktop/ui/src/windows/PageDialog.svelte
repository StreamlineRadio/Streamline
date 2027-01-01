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
	import { Modal } from '@streamline/components';
	import { flushSync, type ComponentProps, type Snippet } from 'svelte';
	import { m } from '../paraglide/messages.js';
	import type { PageInDialog } from './page-in-dialog';

	/**
	 * A dialog of the app with a page of a module in it. The page gets one part, of the same height
	 * from start to end, and the rest is of the app. It asks before it closes on something unsaved on
	 * the page, unless it has a Cancel that drops it (`dropsUnsaved`).
	 */
	let {
		title,
		eyebrow,
		width,
		actions,
		windowTitle,
		page,
		above,
		inPlaceOfPage,
		dropsUnsaved = false,
		onclose
	}: Pick<ComponentProps<typeof Modal>, 'title' | 'eyebrow' | 'width' | 'actions'> & {
		windowTitle: string;
		page?: { height: number; content: Snippet<[PageInDialog]> };
		above?: Snippet;
		/** Below the message on why the page is missing. */
		inPlaceOfPage?: Snippet;
		dropsUnsaved?: boolean;
		onclose: () => void;
	} = $props();

	/** The page says so. Closing the dialog would lose what the user did there. */
	let pageHasUnsaved = $state(false);
	let asksToClose = $state(false);
	let pageArea = $state<HTMLElement>();
	let afterPage = $state<HTMLElement>();
	let pageIsMissing = $state(false);
	let pageIsClosed = $state(false);
	const isGone = $derived(pageIsMissing || pageIsClosed);
	const hasUnsaved = $derived(pageHasUnsaved && !isGone);

	const inDialog: PageInDialog = {
		setUnsaved: (unsaved) => (pageHasUnsaved = unsaved),
		setMissing: (missing) => (pageIsMissing = missing),
		focusPage() {
			const frame = pageArea?.querySelector('iframe');
			if (frame && document.activeElement === pageArea) focusOn(frame);
		},
		close
	};

	/** Whether the page says that it has something unsaved. */
	export const pageIsUnsaved = () => hasUnsaved;

	/** Gives the focus to the page when something isn't saved there. Returns whether it did. */
	export function focusUnsaved(): boolean {
		const frame = hasUnsaved ? pageArea?.querySelector('iframe') : undefined;
		if (frame) focusOn(frame);
		return Boolean(frame);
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
		if (event.shiftKey) goBackIntoPage();
	}

	let isMovingFocus = false;
	function focusOn(control: HTMLElement) {
		isMovingFocus = true;
		control.focus();
		isMovingFocus = false;
	}

	/** Where Tab goes from the page. With nothing after it, that is the start of the dialog. */
	function nextAfterPage() {
		const controls = Array.from(
			afterPage
				?.closest('[role="dialog"]')
				?.querySelectorAll<HTMLElement>('button, input, select') ?? []
		);
		const isAfterPage = (control: HTMLElement) =>
			afterPage!.compareDocumentPosition(control) & Node.DOCUMENT_POSITION_FOLLOWING;
		return controls.find(isAfterPage) ?? controls[0];
	}

	/**
	 * Tab comes out of the page here. The dialog hears nothing of a key in a frame, so without this
	 * the focus would go on to what is behind the dialog.
	 */
	function passPage() {
		if (!isMovingFocus) focusOn(nextAfterPage());
	}

	/**
	 * A script can only focus the frame as a whole, where the keyboard does nothing. The browser does
	 * go to the last control in it, when it comes from the place after the page.
	 */
	function goBackIntoPage() {
		if (afterPage && document.activeElement === nextAfterPage()) focusOn(afterPage);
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
				console.warn('the page of a module kept taking the focus from its dialog');
				flushSync(() => (pageIsClosed = true));
			}
			target.focus();
		});
	}

	function close() {
		if (!hasUnsaved || dropsUnsaved) onclose();
		// A page can ask this while another dialog covers its own, and the question would come on that.
		else if (!pageArea?.closest('[data-modal] [inert]')) asksToClose = true;
	}
</script>

<svelte:window onkeydowncapture={hearTab} onfocusoutcapture={page && keepFocus} />

<Modal {title} {eyebrow} {width} {actions} onClose={close}>
	{@render above?.()}
	{#if page}
		<div>
			<!-- It takes the focus when nothing is above it, or the dialog would open on one of the buttons,
			where Enter changes something. -->
			<div
				bind:this={pageArea}
				role="group"
				aria-label={windowTitle}
				tabindex="-1"
				class={[
					'relative box-content overflow-hidden focus:outline-none',
					(above || actions) && 'rounded border border-primary-800'
				]}
				style:height="{page.height}px"
				onpointerenter={() => (pointerIsOnPage = true)}
				onpointerleave={() => (pointerIsOnPage = false)}
				{@attach above ? undefined : (area: HTMLElement) => area.focus()}
			>
				<!-- What is said about the page is at the top from the start when something can come below
				it, and a scrollbar has its place, so that moves nothing. -->
				<div
					class={[
						'h-full',
						isGone && inPlaceOfPage ? 'overflow-y-auto' : 'overflow-hidden',
						inPlaceOfPage && '[scrollbar-gutter:stable_both-edges]'
					]}
					data-place-of-page={inPlaceOfPage && ''}
				>
					<div class={[!inPlaceOfPage && 'h-full']}>
						{#if pageIsClosed}
							<p
								role="status"
								class="flex h-full items-center justify-center p-4 text-center text-sm text-primary-300"
							>
								{m.window_settings_page_closed()}
							</p>
						{:else}
							{@render page.content(inDialog)}
						{/if}
					</div>
					{#if isGone && inPlaceOfPage}
						<div class="px-3 pb-3">{@render inPlaceOfPage()}</div>
					{/if}
				</div>
			</div>
			<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
			<span bind:this={afterPage} tabindex="0" onfocus={passPage}></span>
		</div>
	{/if}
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
