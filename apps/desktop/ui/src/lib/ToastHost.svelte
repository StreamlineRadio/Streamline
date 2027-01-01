<script lang="ts">
	import { untrack } from 'svelte';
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

	interface Item {
		id: number;
		lastSaid: number;
		place: number;
	}
	interface OfPlugin extends Item {
		moduleId: string;
		name: string;
		message: ModuleMessage;
	}
	type Shown = (Item & { toast: OpenToast }) | OfPlugin;

	/** How many messages of one plugin show at once. */
	const SHOWN_OF_PLUGIN = 3;
	/** What the stack leaves free of the window, in px: its own top, and the count of what waits with
	 * the status bar under it. Its class has the same, for when a message is open. */
	const MARGIN = 72 + 48;
	const GAP = 8;
	/** How high a message is, in px. One that opens has more lines, and gives them up again when
	 * something else needs the room. */
	const ONE_LINE = 46;
	const TWO_LINES = 66;

	const tooltipId = $props.id();

	/** Of everything that is drawn. A message that is said again keeps the place that it has. */
	const places = new SvelteMap<number, number>();

	// The host numbers the messages of plugins and those of the app together.
	const all = $derived(
		[
			...toasts.map((toast): Shown => ({
				id: toast.id,
				lastSaid: toast.id,
				place: toast.id,
				toast
			})),
			...messagesByModule.flatMap(({ moduleId, name, open }) =>
				open.map((message): Shown => ({
					id: message.id,
					lastSaid: message.lastSaid,
					place: places.get(message.id) ?? message.lastSaid,
					moduleId,
					name: inLanguageOfApp(name),
					message
				}))
			)
		].sort((first, second) => first.lastSaid - second.lastSaid)
	);

	let windowHeight = $state(0);
	let focusedId = $state<number>();
	/** Also of those that were drawn and wait now. */
	const heights = new SvelteMap<number, number>();
	const room = $derived(windowHeight - MARGIN + GAP);
	// Too low for a new one of 2 lines, until it is measured. Too high would make the oldest go and
	// come straight back.
	const heightOf = ({ id }: Shown) => (heights.get(id) ?? ONE_LINE) + GAP;
	const heightUnopened = (item: OfPlugin) => Math.min(heightOf(item), TWO_LINES + GAP);

	$effect(() => {
		for (const id of heights.keys()) if (!all.some((item) => item.id === id)) heights.delete(id);
	});

	/** All of the app's own, and what the plugins said last that fits in what those leave. */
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
			if (used > 0 && used + heightUnopened(item) > room) break;
			used += heightUnopened(item);
			picked.push(item);
		}
		return newestFirst.filter((item) => 'toast' in item || picked.includes(item));
	}

	const draw = (id: number, placeNow: () => number) => (element: HTMLElement) => {
		places.set(id, untrack(placeNow));
		const observer = new ResizeObserver(() => heights.set(id, element.offsetHeight));
		observer.observe(element);
		return () => {
			observer.disconnect();
			places.delete(id);
		};
	};

	function onfocusout({ currentTarget, relatedTarget }: FocusEvent & { currentTarget: Element }) {
		// The page is redrawn before the focus is on the next button, also when that is in the same one.
		if (!currentTarget.contains(relatedTarget as Node | null)) focusedId = undefined;
	}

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
	class="fixed top-[4.5rem] right-4 z-50 flex max-w-sm flex-col gap-2 text-primary-100 has-aria-expanded:max-h-[calc(100vh-7.5rem)] *:has-aria-expanded:flex *:has-aria-expanded:min-h-[66px] *:has-aria-expanded:flex-col"
>
	{#snippet toast(item)}
		<!-- An item is a new object each time, and its id is what stays. -->
		{@const itemId = item.id}
		<div
			role="presentation"
			class="group relative flex min-h-0 flex-col"
			onfocusin={() => (focusedId = itemId)}
			{onfocusout}
			{@attach draw(itemId, () => item.place)}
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
		renewed={item.message.lastSaid}
		clamped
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
