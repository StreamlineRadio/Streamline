<script lang="ts">
	import { untrack } from 'svelte';
	import { Toast, ToastStack } from '@streamline/components/internal';
	import { commands, type ModuleMessages } from '../lib/bindings';
	import { m } from '../paraglide/messages.js';
	import { getLocale } from '../paraglide/runtime.js';

	/**
	 * The messages of the modules that have no window. They are apart from the toasts of the app, in
	 * a card with the name and the id of the module, so nothing here looks like it is from Streamline.
	 */
	let { messagesByModule }: { messagesByModule: ModuleMessages[] } = $props();

	/** How many of a module show at once. The rest wait behind its "+N". */
	const SHOWN = 3;
	/** A card with that many messages of 2 lines, and the gap to the next one, in px. */
	const CARD_HEIGHT = 180;
	/** What the column leaves free of the window, in px. */
	const MARGIN = 96;

	const nameOf = ({ name, moduleId }: ModuleMessages) => name[getLocale()] ?? name.en ?? moduleId;

	let windowHeight = $state(0);
	let column = $state<HTMLElement>();
	let hasPointer = $state(false);
	let hasFocus = $state(false);
	const isHeld = $derived(hasPointer || hasFocus);

	// The oldest card is at the bottom, so one that comes moves none of the others. While the pointer
	// or the focus is in the column nothing moves at all: a card that closes leaves a gap. When all of
	// them have closed there is nothing left to keep in place.
	let cards = $state.raw<ModuleMessages[]>([]);
	const room = $derived(Math.max(1, Math.floor((windowHeight - MARGIN) / CARD_HEIGHT)));
	const waiting = $derived(messagesByModule.filter((messages) => !cardOf(messages, cards)).length);

	const cardOf = ({ moduleId }: ModuleMessages, among: ModuleMessages[]) =>
		among.find((card) => card.moduleId === moduleId);

	$effect.pre(() => {
		const before = untrack(() => cards);
		if (!before.some((card) => cardOf(card, messagesByModule))) hasPointer = hasFocus = false;
		const gap = (card: ModuleMessages) => (isHeld ? [{ ...card, open: [] }] : []);
		const stay = before.flatMap((card) => cardOf(card, messagesByModule) ?? gap(card));
		const come = messagesByModule
			.filter((messages) => !cardOf(messages, before))
			.sort((first, second) => first.open[0].id - second.open[0].id);
		cards = [...stay, ...come].slice(0, room);
	});

	// The page doesn't always tell when a button loses the focus because its message closes.
	$effect.pre(() => {
		const openIds = messagesByModule.flatMap(({ open }) => open.map(({ id }) => String(id)));
		const focused = document.activeElement as HTMLElement | null;
		const focusedId = focused?.closest<HTMLElement>('[data-toast-id]')?.dataset.toastId;
		if (focusedId && column?.contains(focused) && !openIds.includes(focusedId)) focused?.blur();
	});

	// WebKit sends no pointerleave once the element under the pointer is gone.
	function releaseOutside({ target }: PointerEvent) {
		if (!column?.contains(target as Node)) hasPointer = false;
	}

	function close(moduleId: string, messageId: number) {
		commands
			.moduleMessageClose(moduleId, messageId)
			.catch((err) => console.warn('cannot close the message of the module', err));
	}
</script>

<svelte:window bind:innerHeight={windowHeight} />
<svelte:document onpointermove={releaseOutside} />
<svelte:body onpointerleave={() => (hasPointer = false)} />

<!-- Below everything of the app that opens over the window, such as a menu or the warning of the status
bar. It is as high as there is room for, and an opened message that doesn't fit scrolls. -->
<div
	role="region"
	aria-label={m.module_messages()}
	class="[container-type:size] pointer-events-none fixed right-4 bottom-8 z-5 flex h-[calc(100vh-6rem)] w-80 flex-col-reverse overflow-x-hidden overflow-y-auto pb-5 text-primary-100"
>
	<!-- With the gaps between the cards, so the pointer can go from one to the other. -->
	<div
		bind:this={column}
		role="presentation"
		class="pointer-events-auto flex shrink-0 flex-col-reverse gap-5"
		onpointerover={() => (hasPointer = true)}
		onpointerleave={() => (hasPointer = false)}
		onfocusin={({ target }) => (hasFocus = (target as Element).matches(':focus-visible'))}
		onfocusout={() => (hasFocus = false)}
	>
		{#each cards as card (card.moduleId)}
			{@const closed = card.open.length === 0}
			<div
				role="group"
				aria-label={m.module_messages_from({ module: nameOf(card) })}
				class={[
					'relative shrink-0 rounded-lg border border-primary-600 bg-primary-900',
					{ invisible: closed }
				]}
				inert={closed}
			>
				<p class="flex flex-col px-2 py-1 text-xs leading-tight">
					<span class="truncate font-medium">
						{m.module_messages_from({ module: nameOf(card) })}
					</span>
					<span class="truncate text-primary-400" title={card.moduleId} translate="no">
						{card.moduleId}
					</span>
				</p>
				<ToastStack
					toasts={card.open}
					max={SHOWN}
					hold={isHeld}
					class="flex flex-col justify-end gap-px overflow-x-clip rounded-b-lg"
				>
					{#snippet toast(message)}
						<Toast
							compact
							growsUpward
							message={message.text}
							type={message.kind}
							durationMs={message.countdownMs}
							renewed={message.repeats}
							onClose={() => close(card.moduleId, message.id)}
						/>
					{/snippet}
				</ToastStack>
			</div>
		{/each}
		{#if waiting > 0}
			<p class="self-end rounded bg-primary-800 px-1.5 text-[0.65rem] leading-4 shadow">
				{m.module_messages_waiting({ count: waiting })}
			</p>
		{/if}
	</div>
</div>
