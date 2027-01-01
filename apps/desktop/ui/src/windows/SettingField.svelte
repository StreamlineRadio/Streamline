<script lang="ts">
	import type { Attachment } from 'svelte/attachments';
	import { m } from '../paraglide/messages.js';
	import { getLocale } from '../paraglide/runtime.js';
	import { takes, type SettingValue, type ShownSetting } from './window-settings';

	/** A number, a choice or a text in the settings dialog. */
	let {
		setting,
		onchange,
		focusOnShow
	}: {
		setting: Extract<ShownSetting, { kind: 'number' | 'choice' | 'text' }>;
		/** Only with a value that the setting takes. */
		onchange: (value: SettingValue) => void;
		/** For the first setting of the dialog. */
		focusOnShow?: Attachment<HTMLElement>;
	} = $props();

	const controlId = $props.id();
	const unitId = `${controlId}-unit`;
	const errorId = `${controlId}-error`;

	const formatNumber = (number: number) =>
		new Intl.NumberFormat(getLocale(), {
			useGrouping: false,
			maximumFractionDigits: 10
		}).format(number);
	const format = (value: SettingValue) =>
		typeof value === 'number' ? formatNumber(value) : String(value);

	/** A number as the user types it, with a comma or a point before the decimals. */
	function parseNumber(text: string) {
		const typed = text.trim().replace(',', '.');
		return /^[+-]?(\d+(\.\d*)?|\.\d+)$/.test(typed) ? Number(typed) : undefined;
	}

	/**
	 * Whether the sign in the text is the one the language groups thousands with, as in 1,000 in
	 * English. Read as a decimal sign that would be 1. After a 0 it can only be a decimal sign.
	 */
	function isGrouped(text: string) {
		const sign = /^\s*[+-]?(?!0[.,])\d+([.,])\d{3}\s*$/.exec(text)?.[1];
		const parts = new Intl.NumberFormat(getLocale()).formatToParts(1_000_000);
		return sign !== undefined && sign === parts.find((part) => part.type === 'group')?.value;
	}

	const invalid = $derived(
		setting.kind === 'number'
			? m.window_settings_number_invalid({
					minimum: formatNumber(setting.minimum),
					maximum: formatNumber(setting.maximum),
					step: formatNumber(setting.step)
				})
			: setting.kind === 'text'
				? m.window_settings_text_too_long({ maximum: setting.maxLength })
				: ''
	);
	const grouped = $derived(
		setting.kind === 'number' ? m.window_settings_number_grouped() : undefined
	);
	const unit = $derived(setting.kind === 'number' ? setting.unit : undefined);

	/** What the user is typing, or typed wrong. It stays when the value changes in another window. */
	let entry = $state<{ text: string; error: string }>();
	const text = $derived(entry?.text ?? format(setting.value));
	let isTyped = false;

	/** An update of the module can change what the setting takes while the dialog is open. */
	const fits = $derived(takes(setting, setting.value));
	const error = $derived(entry?.error ?? (fits ? '' : invalid));

	/** The field shows the value of the setting again. */
	export function dropEntry() {
		isTyped = false;
		entry = undefined;
	}

	/** Whether the field has something that `onchange` didn't get. */
	export const hasEntry = () => setting.kind !== 'choice' && entry !== undefined;

	function type(typed: string) {
		isTyped = true;
		entry = { text: typed, error: '' };
	}

	function commit(typed: string) {
		isTyped = false;
		if (grouped && isGrouped(typed)) {
			entry = { text: typed, error: grouped };
			return;
		}
		const entered = setting.kind === 'number' ? parseNumber(typed) : typed;
		if (!takes(setting, entered)) {
			entry = { text: typed, error: invalid };
			return;
		}
		entry = undefined;
		onchange(entered);
	}

	// The form can go while the user types in it, when the page of the module comes after all. No
	// change event comes for the field then.
	const commitWhenGone = (input: HTMLInputElement) => () => {
		if (isTyped) commit(input.value);
	};

	/** What a screen reader says after the label: the unit, and what is wrong with the entry. */
	const describedBy = $derived(
		[unit && unitId, error && errorId].filter(Boolean).join(' ') || undefined
	);
</script>

<div class="flex min-w-0 flex-1 flex-col gap-1">
	<label for={controlId} class="wrap-anywhere text-primary-100">{setting.label}</label>
	{#if setting.kind === 'choice'}
		<select
			id={controlId}
			class="form-input aria-invalid:border-danger-400"
			aria-invalid={fits ? undefined : true}
			value={setting.value}
			onchange={(event) => onchange(event.currentTarget.value)}
			{@attach focusOnShow}
		>
			{#each setting.choices as choice (choice.value)}
				<option value={choice.value}>{choice.label}</option>
			{/each}
			{#if !fits}
				<option value={setting.value} disabled hidden>{m.window_settings_choice_gone()}</option>
			{/if}
		</select>
	{:else}
		<div class="flex items-center gap-2">
			<input
				id={controlId}
				type="text"
				inputmode={setting.kind === 'number' ? 'decimal' : 'text'}
				class={[
					'form-input min-w-0 aria-invalid:border-danger-400',
					setting.kind === 'number' && 'max-w-40'
				]}
				bind:value={() => text, type}
				onchange={(event) => commit(event.currentTarget.value)}
				onblur={(event) => {
					// No change event comes for a text that is back to what the last one had.
					if (isTyped) commit(event.currentTarget.value);
				}}
				aria-invalid={error ? true : undefined}
				aria-describedby={describedBy}
				{@attach focusOnShow}
				{@attach commitWhenGone}
			/>
			{#if unit}
				<!-- The field gives way first, so a word only breaks when it is as wide as this. -->
				<span id={unitId} class="max-w-3/5 wrap-break-word text-primary-400">{unit}</span>
			{/if}
		</div>
		<!-- The same words, not shown, hold the room for each error at any width. -->
		<div class="grid text-xs">
			<span class="invisible [grid-area:1/1]" aria-hidden="true">{invalid}</span>
			{#if grouped}
				<span class="invisible [grid-area:1/1]" aria-hidden="true">{grouped}</span>
			{/if}
			<span id={errorId} class="text-danger-300 select-text [grid-area:1/1]" role="alert">
				{error}
			</span>
		</div>
	{/if}
</div>
