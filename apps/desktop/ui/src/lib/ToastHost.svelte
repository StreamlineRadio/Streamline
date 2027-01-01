<script lang="ts">
	import { SvelteMap } from 'svelte/reactivity';
	import { Toast, ToastStack } from '@streamline/components/internal';
	import { commands, type ModuleMessage, type ModuleMessages, type OpenToast } from './bindings';
	import { inLanguageOfApp } from './in-language';
	import { translate } from './messages';

	interface Props {
		toasts: OpenToast[];
		/** What the plugins without a window say. */
		messagesByModule?: ModuleMessages[];
	}
	let { toasts, messagesByModule = [] }: Props = $props();

	interface OfPlugin {
		id: number;
		moduleId: string;
		name: string;
		message: ModuleMessage;
	}
	type Shown = { id: number; toast: OpenToast } | OfPlugin;

	/** How many messages of one plugin show at once. */
	const SHOWN_OF_PLUGIN = 3;
	/** What the stack leaves free of the window, in px: its own top, and the count of what waits with
	 * the status bar under it. */
	const MARGIN = 72 + 48;
	const GAP = 8;
	/** A message of 2 lines, in px. */
	const MESSAGE_HEIGHT = 66;

	const tooltipId = $props.id();

	// The host numbers the messages of plugins and those of the app together.
	const all = $derived(
		[
			...toasts.map((toast): Shown => ({ id: toast.id, toast })),
			...messagesByModule.flatMap(({ moduleId, name, open }) =>
				open.map((message): Shown => ({
					id: message.id,
					moduleId,
					name: inLanguageOfApp(name),
					message
				}))
			)
		].sort((first, second) => first.id - second.id)
	);

	let windowHeight = $state(0);
	let focusedId = $state<number>();
	const heights = new SvelteMap<number, number>();
	const room = $derived(windowHeight - MARGIN + GAP);
	const heightOf = ({ id }: Shown) => (heights.get(id) ?? MESSAGE_HEIGHT) + GAP;

	/** All of the app's own, and the newest of the plugins that fit in what those leave. */
	function pick(newestFirst: Shown[]) {
		const ofPlugins = newestFirst.filter((item) => 'message' in item);
		const picked: OfPlugin[] = [];
		let used = newestFirst
			.filter((item) => 'toast' in item)
			.reduce((sum, item) => sum + heightOf(item), 0);
		// The one with the focus doesn't go because its plugin says more.
		for (const item of [
			...ofPlugins.filter(({ id }) => id === focusedId),
			...ofPlugins.filter(({ id }) => id !== focusedId)
		]) {
			const samePlugin = picked.filter(({ moduleId }) => moduleId === item.moduleId);
			if (samePlugin.length === SHOWN_OF_PLUGIN) continue;
			if (used > 0 && used + heightOf(item) > room) break;
			used += heightOf(item);
			picked.push(item);
		}
		return newestFirst.filter((item) => 'toast' in item || picked.includes(item));
	}

	function roomToOpen() {
		const used = [...heights.values()].reduce((sum, height) => sum + height + GAP, 0);
		return room - used;
	}

	const measure = (id: number) => (element: HTMLElement) => {
		const observer = new ResizeObserver(() => heights.set(id, element.offsetHeight));
		observer.observe(element);
		return () => {
			observer.disconnect();
			heights.delete(id);
		};
	};

	function close(toast: OpenToast, actionClicked: boolean) {
		commands
			.toastClose(toast.id, actionClicked)
			.catch((err) => console.warn('cannot tell the host the toast is closed', err));
	}

	function closeMessage({ moduleId, id }: OfPlugin) {
		commands
			.moduleMessageClose(moduleId, id)
			.catch((err) => console.warn('cannot close the message of the plugin', err));
	}
</script>

<svelte:window bind:innerHeight={windowHeight} />

<!-- A stack taller than the window runs off the bottom and clips the oldest toasts, not the newest. -->
<ToastStack
	toasts={all}
	{pick}
	class="fixed top-[4.5rem] right-4 z-50 flex max-w-sm flex-col gap-2 text-primary-100"
>
	{#snippet toast(item)}
		<div
			role="presentation"
			class="group relative"
			onfocusin={() => (focusedId = item.id)}
			onfocusout={() => (focusedId = undefined)}
			{@attach measure(item.id)}
		>
			{#if 'message' in item}
				{@render ofPlugin(item)}
			{:else}
				{@render ofApp(item.toast)}
			{/if}
		</div>
	{/snippet}
</ToastStack>

{#snippet ofApp(openToast: OpenToast)}
	<Toast
		message={translate(openToast.messageKey, openToast.params)}
		type={openToast.kind}
		durationMs={openToast.countdownMs ?? null}
		actionLabel={openToast.actionKey ? translate(openToast.actionKey) : undefined}
		onAction={() => close(openToast, true)}
		onClose={() => close(openToast, false)}
	/>
{/snippet}

{#snippet ofPlugin(item: OfPlugin)}
	<Toast
		message={item.message.text}
		type={item.message.kind}
		durationMs={item.message.countdownMs}
		renewed={item.message.repeats}
		{roomToOpen}
		onClose={() => closeMessage(item)}
	>
		{#snippet sender()}
			<span class="font-semibold">
				<button
					type="button"
					aria-describedby="{tooltipId}-{item.id}"
					class="inline-block max-w-40 truncate rounded-sm align-bottom focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none focus-visible:ring-inset"
				>
					<bdi translate="no">{item.name}</bdi>
				</button>:&nbsp;
			</span>
		{/snippet}
	</Toast>
	<!-- Outside the message, which cuts off what is not in it. -->
	<div
		role="tooltip"
		id="{tooltipId}-{item.id}"
		translate="no"
		class="pointer-events-none invisible absolute bottom-full left-0 z-10 mb-1 max-w-full rounded-sm border border-primary-600 bg-primary-900 px-2 py-1 font-mono text-xs wrap-anywhere shadow-lg group-has-[[aria-describedby]:focus-visible]:visible group-has-[[aria-describedby]:hover]:visible"
	>
		{item.moduleId}
	</div>
{/snippet}
