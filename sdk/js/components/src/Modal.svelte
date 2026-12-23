<script lang="ts" module>
	/** The open dialogs, the top one last. */
	const openDialogs: HTMLElement[] = [];

	const tabbableIn = (dialog: HTMLElement) =>
		Array.from(
			dialog.querySelectorAll<HTMLElement>('a[href], button, input, select, textarea, [tabindex]')
		).filter(
			(control) =>
				control.tabIndex >= 0 &&
				!control.matches(':disabled, [hidden] *, [inert] *, [hidden], [inert]')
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
	import type { Snippet } from 'svelte';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { faXmark } from '@fortawesome/free-solid-svg-icons';
	import type { IconDefinition } from '@fortawesome/fontawesome-svg-core';
	import IconButton from './IconButton.svelte';
	import { m } from './paraglide/messages.js';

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
	let header: HTMLElement;
	let openDialog: HTMLElement | undefined;

	function holdFocus(dialog: HTMLElement) {
		openDialog = dialog;
		openDialogs.push(dialog);
		// Content that has a better place for the focus may have put it there already.
		if (!dialog.contains(document.activeElement)) {
			const controls = tabbableIn(dialog);
			(controls.find((control) => !header.contains(control)) ?? controls[0])?.focus();
		}
		return () => {
			openDialogs.splice(openDialogs.indexOf(dialog), 1);
			const active = document.activeElement;
			// The user has put the focus elsewhere by now.
			if (active !== document.body && !dialog.contains(active)) return;
			if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
			if (document.activeElement === document.body) openDialogs.at(-1)?.focus();
		};
	}

	function handleWindowKeydown(event: KeyboardEvent) {
		// Only the top-most modal answers, so stacked dialogs don't all close or share the focus.
		if (!openDialog || openDialogs.at(-1) !== openDialog) return;
		if (event.key === 'Escape') onClose();
		// WebKitGTK names Shift+Tab `Unidentified`, so the key's place on the keyboard counts too.
		if (event.key === 'Tab' || event.code === 'Tab') keepTabInside(event, openDialog);
	}
</script>

<svelte:window onkeydown={handleWindowKeydown} />

<!-- A press beside the dialog would take the focus out of it. -->
<div
	role="presentation"
	class="fixed inset-0 z-50 flex items-center justify-center bg-black/70 backdrop-blur-sm"
	data-modal
	onmousedown={(event) => {
		if (event.target === event.currentTarget) event.preventDefault();
	}}
>
	<!-- The tabindex lets a press on a plain part of the dialog leave the focus in it. -->
	<div
		role="dialog"
		aria-modal="true"
		aria-labelledby={titleId}
		tabindex="-1"
		style:width
		class="flex max-w-[92vw] flex-col overflow-hidden rounded-lg border border-primary-700 bg-primary-950 shadow-2xl focus:outline-none"
		{@attach holdFocus}
	>
		<div
			bind:this={header}
			class="flex items-center gap-3 border-b border-primary-800 bg-primary-900 px-3 py-2.5"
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
					<span class="text-[0.55rem] font-bold tracking-[0.22em] text-primary-500 uppercase">
						{eyebrow}
					</span>
				{/if}
				<span id={titleId} class="truncate text-sm font-semibold text-primary-100">{title}</span>
			</div>
			<IconButton icon={faXmark} title={m.modal_close()} onclick={onClose} size="xs" />
		</div>

		<div class="flex max-h-[70vh] flex-col gap-4 overflow-y-auto p-4 text-sm">
			{@render children()}
		</div>

		{#if actions}
			<div
				class="flex items-center justify-end gap-2 border-t border-primary-800 bg-primary-900 px-4 py-3"
			>
				{@render actions()}
			</div>
		{/if}
	</div>
</div>
