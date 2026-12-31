<script lang="ts">
	import type { ShowToast } from '@streamline/components';
	import { convertFileSrc } from '@tauri-apps/api/core';
	import { untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import type { HostStore } from '../lib/store.svelte';
	import { getMeterCanvas } from '../meters/meter-canvas';
	import { ARE_YOU_THERE, isPageMessage } from '../module-page/page-message';
	import { m } from '../paraglide/messages.js';
	import type { PageSettings } from '../windows/window-settings';
	import { ModuleConnection } from './module-connection';
	import { openInTurn, PageQuestion, watchModulePage } from './module-pages';

	/**
	 * Each run of the module gets a frame of its own. Without a run there is no page to open, which
	 * looks the same as a page that loads. `resizable` is for a window that the user resizes by its
	 * edges, in the page of the app. With `settings` it is the page of the module in its settings
	 * dialog, and otherwise the one in its window, which needs `showToast`.
	 */
	let {
		windowId,
		moduleId,
		run,
		instanceId,
		store,
		showToast = () => () => {},
		settings,
		resizable = false
	}: {
		windowId: string;
		moduleId: string;
		run: number | null;
		/** Only there with a run. */
		instanceId: string | null;
		store: HostStore;
		showToast?: ShowToast;
		settings?: PageSettings;
		resizable?: boolean;
	} = $props();

	const meterCanvas = getMeterCanvas();
	const pageUrl = $derived(
		`${convertFileSrc(moduleId, 'streamline-module')}/${settings ? 'settings' : ''}`
	);
	let frame = $state<HTMLIFrameElement>();
	let progress = $state<'loading' | 'loaded' | 'failed'>('loading');
	let hasOwnPage = $state(true);
	let mayOpen = $state(false);
	let endTurn = () => {};
	let pageOpened = false;
	let connection: ModuleConnection | undefined;
	let pointerIsDown = $state(false);
	const question = new PageQuestion(() => frame?.contentWindow?.postMessage(ARE_YOU_THERE, '*'));

	// Before the page is updated, so what is known of the frame of one run never counts for the next.
	$effect.pre(() => {
		progress = 'loading';
		hasOwnPage = true;
		pageOpened = false;
		question.answered();
		const ownId = instanceId;
		if (run === null || ownId === null) return;
		connection = untrack(() => {
			const host = { windowId, instanceId: ownId, store, frame: () => frame };
			return new ModuleConnection(
				settings ? { ...host, settings } : { ...host, showToast, meterCanvas }
			);
		});
		endTurn = openInTurn(windowId, () => (mayOpen = true));
		return () => {
			mayOpen = false;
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

	$effect(() => settings?.setMissing(progress === 'failed'));

	// The meters show once their page does.
	$effect(() => {
		if (progress === 'loaded' && !settings) meterCanvas.layOut();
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
			progress = 'loading';
			if (ports[0]) connection?.open(ports[0]);
		} else if (data.event === 'used') {
			// The page of the app hears nothing of a press or the focus in a frame.
			if (document.activeElement === frame) {
				frame.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
			}
		} else if (data.event === 'loaded' || data.event === 'failed') {
			progress = data.event;
		}
	}

	/** A frame does not tell an error from a page, but only the page of a module says it is there. */
	function onLoad() {
		if (!pageOpened) progress = 'failed';
	}
</script>

<svelte:window
	onmessage={onMessage}
	onpointerdowncapture={() => (pointerIsDown = true)}
	onpointerupcapture={() => (pointerIsDown = false)}
	onpointercancelcapture={() => (pointerIsDown = false)}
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
			title={settings ? m.window_title({ name: moduleId, title: m.window_settings() }) : moduleId}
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
	<!-- As wide as RESIZE_MARGIN. The frame would take the pointer here. On the right and at the
	bottom no wider than where a resize starts, as the page can have a scrollbar right beside it. -->
	<div class="absolute inset-y-0 left-0 w-2" data-resize-edge></div>
	<div class="absolute inset-y-0 right-0 w-1.5" data-resize-edge></div>
	<div class="absolute inset-x-0 bottom-0 h-1.5" data-resize-edge></div>
{/if}
