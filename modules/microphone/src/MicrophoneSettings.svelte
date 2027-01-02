<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { LocalOutputWindow, MicrophoneChoices } from './microphone-choices';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';

	interface Props {
		choices: MicrophoneChoices;
		/** Of the device. `null` while none is open. */
		channelCount: number | null;
		localOutputs: LocalOutputWindow[];
		/** Whether closing the dialog would lose something. */
		onunsaved: (unsaved: boolean) => void;
		/** A promise that rejects says that it isn't saved. */
		onsave: (changes: Partial<MicrophoneChoices>) => Promise<unknown>;
		oncancel: () => void;
	}

	const { choices, channelCount, localOutputs, onunsaved, onsave, oncancel }: Props = $props();

	const BUFFERS = [64, 128, 256];
	const SAMPLES_PER_MILLISECOND = 48;
	/** The value of the entry for the first Local Output. */
	const FIRST_OUTPUT = '';

	// The window can change the other ones meanwhile, and a save leaves those alone.
	const atStart = untrack(() => choices);
	let channels = $state(atStart.channels.slice(0, 2).join());
	let bufferFrames = $state(atStart.bufferFrames);
	let onlyOnAir = $state(atStart.selfMonitorOnlyOnAir);
	let monitorOutput = $state(atStart.monitorOutput ?? FIRST_OUTPUT);
	let saveFailed = $state(false);
	let errorText: HTMLElement | null;

	/** One that the device doesn't have stays in the list for as long as it is picked. */
	const channelPicks = $derived.by(() => {
		const all = Array.from({ length: channelCount ?? 2 }, (_, channel) => channel);
		const pairs = all.filter((channel) => channel % 2 === 0 && channel + 1 < all.length);
		const picks = [...all.map(String), ...pairs.map((left) => `${left},${left + 1}`)];
		return picks.includes(channels) ? picks : [...picks, channels];
	});
	const isClosed = $derived(
		monitorOutput !== FIRST_OUTPUT && !localOutputs.some(({ id }) => id === monitorOutput)
	);
	const buffers = $derived(BUFFERS.includes(bufferFrames) ? BUFFERS : [...BUFFERS, bufferFrames]);

	const changes = $derived.by(() => {
		const changed: Partial<MicrophoneChoices> = {};
		if (channels !== choices.channels.slice(0, 2).join()) {
			changed.channels = channels.split(',').map(Number);
		}
		if (bufferFrames !== choices.bufferFrames) changed.bufferFrames = bufferFrames;
		if (onlyOnAir !== choices.selfMonitorOnlyOnAir) changed.selfMonitorOnlyOnAir = onlyOnAir;
		if (monitorOutput !== (choices.monitorOutput ?? FIRST_OUTPUT)) {
			changed.monitorOutput = monitorOutput === FIRST_OUTPUT ? null : monitorOutput;
		}
		return changed;
	});

	$effect(() => onunsaved(Object.keys(changes).length > 0));

	function channelLabel(pick: string) {
		const [left, right] = pick.split(',').map((channel) => Number(channel) + 1);
		return right === undefined
			? m.microphone_settings_channel({ channel: left })
			: m.microphone_settings_channel_pair({ left, right });
	}

	const inMilliseconds = (frames: number) =>
		new Intl.NumberFormat(getLocale(), { maximumFractionDigits: 1 }).format(
			frames / SAMPLES_PER_MILLISECOND
		);

	async function save(event: SubmitEvent) {
		event.preventDefault();
		saveFailed = false;
		try {
			await onsave(changes);
		} catch {
			saveFailed = true;
			await tick();
			// In a small window the dialog scrolls, and then the error can be out of view.
			errorText?.scrollIntoView({ block: 'nearest' });
		}
	}

	/** The dialog gives the focus to the place that this is in. From there it goes on to the first list. */
	function takeFocus(select: HTMLElement) {
		void tick().then(() => {
			const active = document.activeElement;
			if (active !== document.body && active?.contains(select)) select.focus();
		});
	}
</script>

<form class="flex h-full flex-col gap-3 overflow-y-auto p-3 text-sm" onsubmit={save}>
	<label class="flex flex-col gap-1">
		<span class="text-primary-100">{m.microphone_settings_channels()}</span>
		<select class="form-input truncate pr-7" bind:value={channels} {@attach takeFocus}>
			{#each channelPicks as pick (pick)}
				<option value={pick}>{channelLabel(pick)}</option>
			{/each}
		</select>
	</label>
	<label class="flex flex-col gap-1">
		<span class="text-primary-100">{m.microphone_settings_buffer()}</span>
		<select class="form-input truncate pr-7" bind:value={bufferFrames}>
			{#each buffers as frames (frames)}
				<option value={frames}>
					{m.microphone_settings_buffer_frames({ frames, milliseconds: inMilliseconds(frames) })}
				</option>
			{/each}
		</select>
		<span class="text-xs text-primary-300">{m.microphone_settings_buffer_help()}</span>
	</label>
	<label class="flex flex-col gap-1">
		<span class="text-primary-100">{m.microphone_settings_hear()}</span>
		<select class="form-input truncate pr-7" bind:value={onlyOnAir}>
			<option value={false}>{m.microphone_settings_hear_always()}</option>
			<option value={true}>{m.microphone_settings_hear_on_air()}</option>
		</select>
		<span class="text-xs text-primary-300">{m.microphone_settings_hear_help()}</span>
	</label>
	<label class="flex flex-col gap-1">
		<span class="text-primary-100">{m.microphone_settings_output()}</span>
		<select class="form-input truncate pr-7" bind:value={monitorOutput}>
			<option value={FIRST_OUTPUT}>{m.microphone_settings_output_first()}</option>
			{#if isClosed}
				<option value={monitorOutput}>{m.microphone_settings_output_closed()}</option>
			{/if}
			{#each localOutputs as { id, title } (id)}
				<option value={id}>{title}</option>
			{/each}
		</select>
	</label>
	<!-- The same words, not shown, hold the room for the error at any width. -->
	<div class="grid text-xs *:[grid-area:1/1]">
		<span class="invisible" aria-hidden="true">{m.microphone_settings_not_saved()}</span>
		<span bind:this={errorText} class="self-start text-danger-300 select-text" role="alert">
			{saveFailed ? m.microphone_settings_not_saved() : ''}
		</span>
	</div>
	<div class="mt-auto flex flex-wrap justify-end gap-2">
		<button
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={oncancel}
		>
			{m.microphone_settings_cancel()}
		</button>
		<button
			type="submit"
			class="rounded border border-secondary-600 bg-secondary-700 px-3 py-1.5 text-primary-50 hover:bg-secondary-600 focus:border-secondary-500 focus:outline-none"
		>
			{m.microphone_settings_save()}
		</button>
	</div>
</form>
