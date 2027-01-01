<script lang="ts" module>
	import type { WindowDialogs } from './window-dialogs';

	interface OpenDialog {
		element: HTMLElement;
		/** One without these covers the page. */
		windowDialogs?: WindowDialogs;
		/** What gets the focus back. */
		opener: Element | null;
	}

	/** The last one opened last. */
	const openDialogs: OpenDialog[] = [];

	/** The one that closed last, for another that takes its place in the same update. */
	let closedDialog: OpenDialog | undefined;

	/** The dialog that covers the page in which the mouse was last pressed. */
	let pressedIn: HTMLElement | undefined;

	/** The top dialog of a window, or without one the top dialog of those that cover the page. */
	const topDialog = (windowDialogs?: WindowDialogs) =>
		openDialogs.filter((dialog) => dialog.windowDialogs === windowDialogs).at(-1)?.element;

	/** Those that cover the page lie on each other, and only the top one can be used. */
	function blockAllButTop() {
		const top = topDialog();
		for (const { element, windowDialogs } of openDialogs) {
			if (!top || windowDialogs) continue;
			// One can be written inside another, and what is inert is so all the way down. The inner one
			// covers the outer one by itself.
			element.toggleAttribute('inert', !element.contains(top) && !top.contains(element));
		}
	}

	const tabbableIn = (dialog: HTMLElement) =>
		Array.from(
			dialog.querySelectorAll<HTMLElement>('a[href], button, input, select, textarea, [tabindex]')
		).filter(
			(control) =>
				control.tabIndex >= 0 &&
				!control.matches(':disabled, [hidden] *, [inert] *, [hidden], [inert]') &&
				// Older versions of WebKit don't have it.
				control.checkVisibility?.({ visibilityProperty: true }) !== false
		);

	/** The browser moves Tab through the dialog. At its ends, and from outside it, Tab goes round. */
	function keepTabInside(event: KeyboardEvent, dialog: HTMLElement) {
		const controls = tabbableIn(dialog);
		const from = document.activeElement;
		const onwards = event.shiftKey
			? Node.DOCUMENT_POSITION_PRECEDING
			: Node.DOCUMENT_POSITION_FOLLOWING;
		if (
			dialog.contains(from) &&
			controls.some((control) => from!.compareDocumentPosition(control) & onwards)
		) {
			return;
		}
		event.preventDefault();
		controls.at(event.shiftKey ? -1 : 0)?.focus();
	}
</script>

<script lang="ts">
	import { tick, untrack, type Snippet } from 'svelte';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { faXmark } from '@fortawesome/free-solid-svg-icons';
	import type { IconDefinition } from '@fortawesome/fontawesome-svg-core';
	import IconButton from './IconButton.svelte';
	import { m } from './paraglide/messages.js';
	import { getWindowDialogs } from './window-dialogs';

	interface Props {
		title: string;
		eyebrow?: string;
		icon?: IconDefinition;
		onClose: () => void;
		width?: string;
		children: Snippet;
		actions?: Snippet;
	}

	const { title, eyebrow, icon, onClose, width = '26rem', children, actions }: Props = $props();

	const titleId = `modal-title-${crypto.randomUUID().slice(0, 8)}`;

	// Read before the dialog or anything in it can take the focus.
	const opener = document.activeElement;
	const windowDialogs = getWindowDialogs();
	let header = $state<HTMLElement>();
	let openDialog: HTMLElement | undefined;
	// Moving an element takes the focus out of it, so the content comes after the move.
	let hasContent = $state(!windowDialogs);

	function open(dialog: HTMLElement) {
		openDialog = dialog;
		const own: OpenDialog = { element: dialog, windowDialogs, opener };
		// What was in that one is gone, so this one gives the focus back to where that one would have.
		if (closedDialog?.element.contains(own.opener)) own.opener = closedDialog.opener;
		openDialogs.push(own);
		blockAllButTop();
		// What the layer reads must not open the dialog again when it changes.
		const takeOut = untrack(() => windowDialogs?.open(dialog));
		if (windowDialogs) void tick().then(() => (hasContent = true));
		return () => {
			openDialogs.splice(openDialogs.indexOf(own), 1);
			closedDialog = own;
			// Before the focus goes back, which what is inert can't take.
			blockAllButTop();
			// One over this one that closes after it, as when both go at once, has nothing here to go back to.
			for (const over of openDialogs) if (dialog.contains(over.opener)) over.opener = own.opener;
			const active = document.activeElement;
			// A press on the title bar of another window can leave the focus in this dialog.
			const isAtWork = windowDialogs?.isInFocus() ?? true;
			const hadFocus = isAtWork && (dialog.contains(active) || active === document.body);
			takeOut?.();
			// The user works elsewhere by now.
			if (!hadFocus) return;
			// Without scrolling, so what was below stays as it was.
			if (own.opener instanceof HTMLElement && own.opener.isConnected) {
				own.opener.focus({ preventScroll: true });
			}
			if (document.activeElement === document.body) topDialog(windowDialogs)?.focus();
		};
	}

	function takeFocus(content: HTMLElement) {
		// A dialog that covers the page is in front of this one and keeps the focus.
		if (windowDialogs && topDialog()) {
			if (opener instanceof HTMLElement) opener.focus();
			return;
		}
		// Content that has a better place for the focus may have put it there already.
		if (content.contains(document.activeElement)) return;
		const controls = tabbableIn(content);
		(controls.find((control) => !header?.contains(control)) ?? controls[0])?.focus();
	}

	/**
	 * The second click of a double-click was for the dialog that was here before, unless the first one
	 * was in this one too.
	 */
	function dropLeftOver(event: MouseEvent) {
		// One written inside this one sees to its own clicks.
		if ((event.target as Element).closest('[data-modal]') !== event.currentTarget) return;
		if (event.detail <= 1) {
			if (event.type === 'mousedown') pressedIn = openDialog;
		} else if (pressedIn !== openDialog) {
			event.preventDefault();
			event.stopPropagation();
		}
	}

	/** A held key was for the dialog that was here before, or would answer this one twice. */
	function dropHeldKey(event: KeyboardEvent) {
		// Where Enter writes a new line, a held one writes more and answers nothing.
		const writesLines = (event.target as Element).matches(
			'textarea, [contenteditable]:not([contenteditable="false"])'
		);
		if (event.repeat && event.key === 'Enter' && !writesLines) event.preventDefault();
	}

	/** Only the top dialog answers, so stacked dialogs don't all close or share the focus. */
	function hasKeys(dialog: HTMLElement) {
		const coversPage = topDialog();
		if (coversPage || !windowDialogs) return dialog === coversPage;
		return dialog === topDialog(windowDialogs) && windowDialogs.isInFocus();
	}

	function handleWindowKeydown(event: KeyboardEvent) {
		// Something in the dialog had a use for the key, such as a menu that closes with Escape.
		if (event.defaultPrevented || !openDialog || !hasKeys(openDialog)) return;
		if (event.key === 'Escape') {
			// In a page of a plugin, Streamline then knows that the key was for this dialog.
			event.preventDefault();
			// A key that is held was for the dialog that was here before.
			if (!event.repeat) onClose();
		}
		// WebKitGTK names Shift+Tab `Unidentified`, so the key's place on the keyboard counts too.
		if (event.key === 'Tab' || event.code === 'Tab') keepTabInside(event, openDialog);
	}
</script>

<svelte:window onkeydown={handleWindowKeydown} />

{#if windowDialogs}
	<!-- The dialog itself moves out of here, so this holds its place in the window. -->
	<div class="contents">{@render frame()}</div>
{:else}
	<!-- A press beside the dialog would take the focus out of it. -->
	<div
		role="presentation"
		class="[container-type:size] fixed inset-0 z-50 flex items-center justify-center bg-black/70 backdrop-blur-sm"
		data-modal
		onmousedowncapture={dropLeftOver}
		onclickcapture={dropLeftOver}
		onkeydowncapture={dropHeldKey}
		onmousedown={(event) => {
			if (event.target === event.currentTarget) event.preventDefault();
		}}
	>
		{@render frame()}
	</div>
{/if}

{#snippet frame()}
	<!-- The tabindex lets a press on a plain part of the dialog leave the focus in it. -->
	<div
		role="dialog"
		aria-modal={windowDialogs ? undefined : 'true'}
		aria-labelledby={titleId}
		tabindex="-1"
		style:width
		class={[
			'group/dialog flex scroll-pt-13 flex-col overflow-hidden rounded-lg border border-primary-700 bg-primary-950 shadow-2xl focus:outline-none',
			// With `data-scrolls-along` in the actions, a dialog with little height scrolls as a whole. That is
			// for actions of Streamline itself that would leave hardly any room for the rest.
			'[@container_(max-height:20rem)]:has-data-scrolls-along:overflow-y-auto',
			windowDialogs ? 'max-h-[100cqh] max-w-[100cqw]' : 'max-h-full max-w-[92vw]'
		]}
		{@attach open}
	>
		{#if hasContent}
			<div class="contents" {@attach takeFocus}>
				<div
					bind:this={header}
					class="sticky top-0 z-10 flex shrink-0 items-center gap-3 border-b border-primary-800 bg-primary-900 px-3 py-2.5"
					data-drag-handle={windowDialogs ? '' : undefined}
				>
					{#if icon}
						<div
							class="flex h-9 w-9 items-center justify-center rounded border border-primary-700 bg-primary-800 text-base text-secondary-400"
						>
							<FontAwesomeIcon {icon} />
						</div>
					{/if}
					<div class="flex min-w-0 flex-1 flex-col leading-tight">
						{#if eyebrow}
							<span
								class="truncate text-[0.55rem] font-bold tracking-[0.22em] text-primary-500 uppercase"
								title={eyebrow}
							>
								{eyebrow}
							</span>
						{/if}
						<span id={titleId} class="truncate text-sm font-semibold text-primary-100">
							{title}
						</span>
					</div>
					<!-- The second click of a double-click was for the dialog that was here before. -->
					<IconButton
						icon={faXmark}
						title={m.modal_close()}
						onclick={(event) => event.detail > 1 || onClose()}
						size="xs"
					/>
				</div>

				<div
					class={[
						'flex max-h-[70vh] flex-col gap-4 overflow-y-auto p-4 text-sm',
						'[@container_(max-height:20rem)]:group-has-data-scrolls-along/dialog:max-h-none',
						'[@container_(max-height:20rem)]:group-has-data-scrolls-along/dialog:shrink-0',
						'[@container_(max-height:20rem)]:group-has-data-scrolls-along/dialog:overflow-visible'
					]}
					data-dialog-body
				>
					{@render children()}
				</div>

				{#if actions}
					<div
						class="flex shrink-0 items-center justify-end gap-2 border-t border-primary-800 bg-primary-900 px-4 py-3"
					>
						{@render actions()}
					</div>
				{/if}
			</div>
		{/if}
	</div>
{/snippet}
