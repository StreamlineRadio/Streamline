<script lang="ts">
	import type { ShowToast } from '@streamline/components';
	import { convertFileSrc } from '@tauri-apps/api/core';
	import { untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import type { HostStore } from '../lib/store.svelte';
	import { getMeterCanvas } from '../meters/meter-canvas';
	import { ARE_YOU_THERE, isPageMessage } from '../module-page/page-message';
	import { m } from '../paraglide/messages.js';
	import type { PageOfDialog } from '../windows/page-in-dialog';
	import type { PageSettings } from '../windows/window-settings';
	import { ModuleConnection } from './module-connection';
	import { openInTurn, PageQuestion, watchModulePage } from './module-pages';
	import type { PageDialogs } from './page-dialogs.svelte';

	/**
	 * Each run of the module gets a frame of its own. Without a run there is no page to open, which
	 * looks the same as a page that loads. `resizable` is for a window that the user resizes by its
	 * edges, in the page of the app. With `settings` it is the page of the module in its settings
	 * dialog, and with `dialog` the one in a dialog that it opened. Otherwise it is the one in its
	 * window, which needs `showToast` and `dialogs`.
	 */
	let {
		windowId,
		moduleId,
		run,
		instanceId,
		store,
		showToast = () => () => {},
		dialogs,
		settings,
		dialog,
		resizable = false
	}: {
		windowId: string;
		moduleId: string;
		run: number | null;
		/** Only there with a run. */
		instanceId: string | null;
		store: HostStore;
		showToast?: ShowToast;
		dialogs?: PageDialogs;
		settings?: PageSettings;
		dialog?: PageOfDialog;
		resizable?: boolean;
	} = $props();

	const SLOW_AFTER_MS = 10_000;
	/** A page says that it is there while it loads, but the frame can have loaded before that arrives. */
	const SAYS_IT_IS_THERE_WITHIN_MS = 1000;

	const meterCanvas = getMeterCanvas();
	const inDialog = $derived(settings ?? dialog);
	const page = $derived(settings ? 'settings' : dialog ? 'dialog' : '');
	const pageUrl = $derived(`${convertFileSrc(moduleId, 'streamline-module')}/${page}`);
	const titleOfPage = $derived(settings ? m.window_settings() : dialog?.title);
	let frame = $state<HTMLIFrameElement>();
	let progress = $state<'loading' | 'loaded' | 'failed'>('loading');
	let hasOwnPage = $state(true);
	let mayOpen = $state(false);
	let endTurn = () => {};
	let isSlow = $state(false);
	let pageOpened = false;
	let missingTimer: ReturnType<typeof setTimeout> | undefined;
	let connection: ModuleConnection | undefined;
	let pointerIsDown = $state(false);
	/** The user pressed elsewhere since, and the browser left the focus here, as on a title bar. */
	let hasOldFocus = false;
	const question = new PageQuestion(() => frame?.contentWindow?.postMessage(ARE_YOU_THERE, '*'));

	// Before the page is updated, so what is known of the frame of one run never counts for the next.
	$effect.pre(() => {
		progress = 'loading';
		hasOwnPage = true;
		pageOpened = false;
		hasOldFocus = false;
		question.answered();
		const ownId = instanceId;
		if (run === null || ownId === null) return;
		connection = untrack(() => {
			const host = { windowId, instanceId: ownId, store, frame: () => frame };
			if (settings) return new ModuleConnection({ ...host, settings });
			if (dialog) return new ModuleConnection({ ...host, dialog });
			return new ModuleConnection({ ...host, showToast, meterCanvas, dialogs: dialogs! });
		});
		endTurn = openInTurn(windowId, () => (mayOpen = true));
		return () => {
			mayOpen = false;
			clearTimeout(missingTimer);
			endTurn();
			connection?.close();
		};
	});

	$effect(() => {
		if (progress !== 'loading') endTurn();
	});

	$effect(() => {
		if (!frame) return;
		// Before its script runs, nobody in the frame can answer.
		return watchModulePage(windowId, () =>
			pageOpened && question.isUnanswered() ? 'hung' : 'alive'
		);
	});

	$effect(() => {
		if (settings) connection?.showSettings(settings.values);
	});

	// A page that hangs never says that it fails, and what it shows would stay out of reach.
	$effect(() => {
		if (progress !== 'loading') return;
		const timer = setTimeout(() => (isSlow = true), SLOW_AFTER_MS);
		return () => {
			clearTimeout(timer);
			isSlow = false;
		};
	});

	$effect(() => inDialog?.setMissing(progress === 'failed' || isSlow));

	$effect(() => {
		if (progress === 'loaded') dialog?.focusPage();
	});

	// The meters show once their page does.
	$effect(() => {
		if (progress === 'loaded' && !inDialog) meterCanvas.layOut();
	});

	function onMessage({ source, data, ports }: MessageEvent<unknown>) {
		if (!frame || source !== frame.contentWindow || !isPageMessage(data)) return;
		question.answered();
		if (data.moduleId !== moduleId) {
			// The module took its frame to the page of another one, which would pass for it here.
			hasOwnPage = false;
			progress = 'failed';
			connection?.close();
		} else if (data.event === 'opened') {
			pageOpened = true;
			clearTimeout(missingTimer);
			progress = 'loading';
			if (ports[0]) connection?.open(ports[0]);
		} else if (data.event === 'used' || data.event === 'focused') {
			// The page of the app hears nothing of a press or the focus in a frame. On a busy computer it
			// hears of the focus after the user has pressed in another window.
			const isOutdated = data.event === 'focused' && hasOldFocus;
			if (document.activeElement === frame && !isOutdated) {
				frame.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
			}
			void dialogs?.hearPress(frame);
		} else if (data.event === 'pressed' || data.event === 'letGo') {
			connection?.hear(data.event);
		} else if (data.event === 'loaded' || data.event === 'failed') {
			progress = data.event;
		}
	}

	function onPointerDown() {
		pointerIsDown = true;
		hasOldFocus = document.activeElement === frame;
	}

	function onPointerUp() {
		pointerIsDown = false;
		// A press on most other places does take the focus out of the frame, right after it began.
		hasOldFocus &&= document.activeElement === frame;
	}

	/** A frame does not tell an error from a page, but only the page of a module says it is there. */
	function onLoad() {
		clearTimeout(missingTimer);
		if (pageOpened) return;
		missingTimer = setTimeout(() => (progress = 'failed'), SAYS_IT_IS_THERE_WITHIN_MS);
	}
</script>

<svelte:window
	onmessage={onMessage}
	onpointerdowncapture={onPointerDown}
	onpointerupcapture={onPointerUp}
	onpointercancelcapture={onPointerUp}
	onfocusincapture={() => (hasOldFocus = false)}
/>

{#if run !== null && mayOpen && hasOwnPage}
	{#key run}
		<!-- While the pointer is down in the app, the user drags a window, which may go over this one. -->
		<iframe
			bind:this={frame}
			class={[
				'absolute inset-0 size-full',
				progress !== 'loaded' && 'invisible',
				pointerIsDown && 'pointer-events-none'
			]}
			title={titleOfPage ? m.window_title({ name: moduleId, title: titleOfPage }) : moduleId}
			sandbox="allow-scripts allow-forms"
			src={pageUrl}
			onload={onLoad}
		></iframe>
	{/key}
{/if}
<!-- In the dialog with the settings, it takes the room that it needs: the form may come below it. -->
<div
	role="status"
	class={[
		'pointer-events-none flex items-center justify-center p-4 text-center text-sm text-primary-300',
		settings ? 'relative h-full' : 'absolute inset-0'
	]}
>
	{#if progress === 'loading'}
		<!-- Not at once: most modules are there before anyone can read it. -->
		<span in:fade={{ delay: 500, duration: 100 }}>{m.module_loading()}</span>
	{:else if progress === 'failed'}
		<span>{m.module_load_failed()}</span>
	{/if}
</div>
{#if resizable}
	<!-- As wide as RESIZE_MARGIN. The frame would take the pointer here. -->
	<div class="absolute inset-y-0 left-0 w-2" data-resize-edge></div>
	<div class="absolute inset-y-0 right-0 w-2" data-resize-edge></div>
	<div class="absolute inset-x-0 bottom-0 h-2" data-resize-edge></div>
{/if}
