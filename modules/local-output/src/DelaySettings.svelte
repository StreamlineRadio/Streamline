<script lang="ts">
	import { tick } from 'svelte';
	import { m } from './paraglide/messages.js';

	interface Props {
		/** The saved delay. `undefined` while there is no output to delay. */
		savedMs: number | undefined;
		longestMs: number;
		/** The user wants to hear this delay, and nothing is saved yet. */
		ontry: (delayMs: number) => void;
		/** Whether closing the dialog would lose something. */
		onunsaved: (unsaved: boolean) => void;
		/** A promise that rejects says that it isn't saved. */
		onsave: (delayMs: number) => Promise<unknown>;
		oncancel: () => void;
	}

	const { savedMs, longestMs, ontry, onunsaved, onsave, oncancel }: Props = $props();

	/** The last one that the output can have, which is what the user hears. */
	let heardMs = $derived(savedMs ?? 0);
	/** What the number field has. An entry that is no number is `null`. */
	let enteredMs = $derived<number | null | undefined>(heardMs);
	let error = $state('');
	let numberField: HTMLInputElement;
	let errorText: HTMLElement | null;

	const invalid = $derived(m.local_output_delay_invalid({ longest: longestMs }));
	const isWrong = $derived(enteredMs !== heardMs);

	$effect(() => onunsaved(isWrong || heardMs !== (savedMs ?? 0)));

	const takes = (delayMs: number | null | undefined): delayMs is number =>
		Number.isInteger(delayMs) && delayMs! >= 0 && delayMs! <= longestMs;

	function enter(delayMs: number | null | undefined) {
		error = '';
		if (takes(delayMs)) {
			heardMs = delayMs;
			ontry(delayMs);
		}
		enteredMs = delayMs;
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (isWrong) {
			numberField.focus();
			await show(invalid);
			return;
		}
		error = '';
		await onsave(heardMs).catch(() => show(m.local_output_delay_not_saved()));
	}

	/** In a small window the dialog scrolls, and then the error can be out of view. */
	async function show(reason: string) {
		error = reason;
		await tick();
		errorText?.scrollIntoView({ block: 'nearest' });
	}

	/** The dialog gives the focus to the place that this is in. From there it goes on to the slider. */
	function takeFocus(slider: HTMLElement) {
		void tick().then(() => {
			const active = document.activeElement;
			if (active !== document.body && active?.contains(slider)) slider.focus();
		});
	}
</script>

<form class="flex h-full flex-col gap-2 overflow-y-auto p-3 text-sm" novalidate onsubmit={save}>
	<div class="flex flex-col gap-1">
		<span class="text-primary-100" aria-hidden="true">{m.local_output_delay()}</span>
		<div class="flex items-center gap-2">
			<input
				type="range"
				min="0"
				max={longestMs}
				step="1"
				bind:value={() => heardMs, enter}
				disabled={savedMs === undefined}
				aria-label={m.local_output_delay()}
				aria-valuetext={m.local_output_delay_value({ delay: heardMs })}
				class="min-w-0 flex-1 accent-secondary-600"
				{@attach takeFocus}
			/>
			<input
				bind:this={numberField}
				type="number"
				min="0"
				max={longestMs}
				step="1"
				bind:value={() => enteredMs, enter}
				onchange={() => (error = isWrong ? invalid : '')}
				disabled={savedMs === undefined}
				aria-label={m.local_output_delay_ms()}
				aria-invalid={error && isWrong ? true : undefined}
				class="form-input w-16 shrink-0 [appearance:textfield] tabular-nums aria-invalid:border-danger-400 [&::-webkit-inner-spin-button]:appearance-none"
			/>
			<span class="shrink-0 text-primary-400" aria-hidden="true">
				{m.local_output_delay_unit()}
			</span>
		</div>
	</div>
	<p class="text-xs text-primary-300">{m.local_output_delay_help()}</p>
	<!-- The same words, not shown, hold the room for each error at any width. -->
	<div class="grid text-xs *:[grid-area:1/1]">
		<span class="invisible" aria-hidden="true">{invalid}</span>
		<span class="invisible" aria-hidden="true">{m.local_output_delay_not_saved()}</span>
		<span bind:this={errorText} class="self-start text-danger-300 select-text" role="alert">
			{error}
		</span>
	</div>
	<div class="mt-auto flex flex-wrap justify-end gap-2">
		<button
			type="button"
			class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
			onclick={oncancel}
		>
			{m.local_output_delay_cancel()}
		</button>
		<button
			type="submit"
			disabled={savedMs === undefined}
			class="rounded border border-secondary-600 bg-secondary-700 px-3 py-1.5 text-primary-50 hover:bg-secondary-600 focus:border-secondary-500 focus:outline-none disabled:opacity-50"
		>
			{m.local_output_delay_save()}
		</button>
	</div>
</form>
