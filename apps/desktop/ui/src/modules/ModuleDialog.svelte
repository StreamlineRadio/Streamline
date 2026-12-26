<script lang="ts">
	import { Question } from '@streamline/components/internal';
	import type { HostStore } from '../lib/store.svelte';
	import { m } from '../paraglide/messages.js';
	import type { PageInDialog, PageOfDialog } from '../windows/page-in-dialog';
	import PageDialog from '../windows/PageDialog.svelte';
	import ModuleFrame from './ModuleFrame.svelte';
	import type { OpenDialog } from './page-dialogs.svelte';
	import { isolated } from './shown-text';

	/**
	 * A dialog that a module opened from its window. The title starts with the name of the module, and
	 * its id is above that, so nobody takes it for a dialog of Streamline.
	 */
	let {
		opened,
		name,
		windowId,
		moduleId,
		run,
		instanceId,
		store
	}: {
		opened: OpenDialog;
		name: string;
		windowId: string;
		moduleId: string;
		run: number | null;
		instanceId: string | null;
		store: HostStore;
	} = $props();

	/** What the dialog has left and right of the page, with its border. */
	const BESIDE_PAGE = 34;

	const titled = (title?: string) =>
		title ? m.window_title({ name: isolated(name), title }) : isolated(name);

	const withAnswer = (inDialog: PageInDialog, title = '', value: unknown): PageOfDialog => ({
		...inDialog,
		focusPage: () => {
			if (opened.takesKeyboard()) inDialog.focusPage();
		},
		title,
		value,
		answer: opened.answer
	});
</script>

{#if opened.kind === 'question'}
	{@const { title, text, confirm, cancel, destructive } = opened.question}
	<Question
		eyebrow={moduleId}
		title={titled(title)}
		{text}
		answers={[{ label: confirm, destructive, onselect: () => opened.answer(true) }]}
		cancelLabel={cancel}
		oncancel={opened.dismiss}
	/>
{:else}
	{@const { title, width, height, value } = opened.dialog}
	<PageDialog
		eyebrow={moduleId}
		title={titled(title)}
		windowTitle={titled(title)}
		width="{width + BESIDE_PAGE}px"
		page={{ height, content }}
		onclose={opened.dismiss}
	/>
	{#snippet content(inDialog: PageInDialog)}
		{@const dialog = withAnswer(inDialog, title, value)}
		<ModuleFrame {windowId} {moduleId} {run} {instanceId} {store} {dialog} />
	{/snippet}
{/if}
