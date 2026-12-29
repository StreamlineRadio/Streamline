<script lang="ts">
	import { untrack } from 'svelte';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { faChevronDown } from '@fortawesome/free-solid-svg-icons';
	import FormField from './FormField.svelte';
	import { m } from '../paraglide/messages.js';

	interface Props {
		label: string;
		value: number;
		options: number[];
		suffix?: string;
		decimal?: boolean;
		format?: (value: number) => string;
		parse?: (text: string) => number | null;
		error?: string;
		errorBelow?: 'start' | 'end';
	}

	const defaultFormat = (value: number) => String(value);
	const defaultParse = (text: string): number | null => {
		const trimmed = text.trim();
		if (trimmed === '') return null;
		const parsed = Number(trimmed);
		return Number.isFinite(parsed) ? parsed : null;
	};

	let {
		label,
		value = $bindable(),
		options,
		suffix,
		decimal = false,
		format = defaultFormat,
		parse = defaultParse,
		error,
		errorBelow
	}: Props = $props();

	const instanceId = $props.id();
	const listId = `${instanceId}-list`;

	let text = $state(untrack(() => format(value)));
	let isOpen = $state(false);
	/** The option the arrow keys are on, which Tab or Enter chooses. The focus stays on the input. */
	let highlighted: number | null = $state(null);
	let wrapperElement: HTMLDivElement | undefined;
	let inputElement: HTMLInputElement | undefined;

	// Track which value the displayed text reflects so we can detect external
	// changes (parent re-binds value) without overwriting transient user typing.
	let textOwnsValue = value;

	/* v8 ignore next -- @preserve: reactive sync when parent re-binds value; requires wrapper component to test */
	$effect(() => {
		if (value !== textOwnsValue) {
			text = format(value);
			textOwnsValue = value;
		}
	});

	function commitText(newText: string) {
		text = newText;
		const parsed = parse(newText);
		if (parsed !== null) {
			value = parsed;
			textOwnsValue = parsed;
		}
	}

	function handleInput(event: Event) {
		highlighted = null;
		commitText((event.target as HTMLInputElement).value);
	}

	function closeList() {
		isOpen = false;
		highlighted = null;
	}

	// When the window gets its focus back, the field that had the focus gets a focus event too.
	let hadFocus = false;

	function handleFocus() {
		if (!hadFocus) isOpen = true;
		hadFocus = true;
	}

	function handleBlur() {
		// Still the active element: the window lost the focus, not the field.
		hadFocus = document.activeElement === inputElement;
		// Snap display back to canonical formatting if user left an unparsable value
		text = format(value);
	}

	function pickOption(option: number) {
		value = option;
		textOwnsValue = option;
		text = format(option);
		// The focus stays with the field, so Tab goes on from there. Taking it opens the list.
		inputElement?.focus();
		closeList();
	}

	function toggleDropdown() {
		if (isOpen) closeList();
		else {
			isOpen = true;
			inputElement?.focus();
		}
	}

	function handleWindowMousedown(event: MouseEvent) {
		if (!isOpen) return;
		if (wrapperElement && !wrapperElement.contains(event.target as Node)) {
			closeList();
		}
	}

	function moveHighlight(step: 1 | -1) {
		const last = options.length - 1;
		isOpen = true;
		if (highlighted === null) highlighted = step === 1 ? 0 : last;
		else highlighted = Math.min(Math.max(highlighted + step, 0), last);
	}

	function handleKeydown(event: KeyboardEvent) {
		// WebKitGTK names Shift+Tab `Unidentified`, so the key's place on the keyboard counts too.
		if (event.key === 'Tab' || event.code === 'Tab') {
			if (highlighted !== null) pickOption(options[highlighted]);
			else closeList();
		} else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			moveHighlight(event.key === 'ArrowDown' ? 1 : -1);
		} else if (event.key === 'Enter' && isOpen && highlighted !== null) {
			event.preventDefault();
			pickOption(options[highlighted]);
		} else if (event.key === 'Escape' && isOpen) {
			closeList();
			event.stopPropagation();
		}
	}
</script>

<!--
	Click-away relies on `wrapperElement.contains(event.target)` so the dropdown
	must remain in this component's DOM subtree. If the panel is ever portalled
	out (e.g. for z-index headaches), update handleWindowMousedown to test the
	panel ref too — otherwise any click inside the portal closes the dropdown.
-->
<svelte:window onmousedown={handleWindowMousedown} />

<FormField {label} {error} {errorBelow}>
	<div bind:this={wrapperElement} class="relative">
		<input
			bind:this={inputElement}
			type="text"
			inputmode={decimal ? 'decimal' : 'numeric'}
			pattern={decimal ? '[0-9.]*' : '[0-9]*'}
			value={text}
			oninput={handleInput}
			onfocus={handleFocus}
			onmousedown={() => (isOpen = true)}
			onblur={handleBlur}
			onkeydown={handleKeydown}
			role="combobox"
			aria-expanded={isOpen}
			aria-controls={isOpen ? listId : undefined}
			aria-autocomplete="list"
			aria-activedescendant={highlighted === null ? undefined : `${listId}-${highlighted}`}
			aria-invalid={error ? true : undefined}
			class={['form-input aria-invalid:border-danger-400', suffix ? 'pr-16' : 'pr-9']}
		/>
		{#if suffix}
			<span
				class="pointer-events-none absolute inset-y-0 right-7 flex items-center font-mono text-[0.6rem] tracking-wider text-primary-500 uppercase"
			>
				{suffix}
			</span>
		{/if}
		<button
			type="button"
			tabindex="-1"
			aria-label={m.combo_field_toggle_options()}
			onmousedown={(event) => event.preventDefault()}
			onclick={toggleDropdown}
			class="absolute inset-y-0 right-0 flex w-7 items-center justify-center border-l border-primary-700/40 text-primary-500 transition-colors hover:text-primary-200"
		>
			<FontAwesomeIcon
				icon={faChevronDown}
				class="text-xs transition-transform {isOpen ? 'rotate-180' : ''}"
			/>
		</button>
		{#if isOpen}
			<div
				id={listId}
				role="listbox"
				class={[
					// `box-content`: the border is not part of the height, which is that of 6 options.
					'absolute inset-x-0 top-full z-30 box-content max-h-48 overflow-y-auto rounded border border-primary-700 bg-primary-950 shadow-xl',
					// The list opens with the focus, which a refused save puts here.
					error && errorBelow ? 'mt-5' : 'mt-1'
				]}
			>
				{#each options as option, index (option)}
					<button
						id="{listId}-{index}"
						type="button"
						role="option"
						tabindex="-1"
						aria-selected={highlighted === index}
						onmousedown={(event) => event.preventDefault()}
						onclick={() => pickOption(option)}
						{@attach (element) => {
							if (highlighted === index) element.scrollIntoView({ block: 'nearest' });
						}}
						class={[
							'flex w-full items-center justify-between gap-2 px-2 py-1.5 text-left text-sm transition-colors',
							highlighted === index
								? 'bg-primary-700 text-primary-50'
								: value === option
									? 'bg-primary-800 text-secondary-300'
									: 'text-primary-100 hover:bg-primary-800 hover:text-primary-50'
						]}
					>
						<span class="font-mono">{format(option)}</span>
						{#if suffix}
							<span class="font-mono text-[0.6rem] tracking-wider text-primary-500 uppercase">
								{suffix}
							</span>
						{/if}
					</button>
				{/each}
			</div>
		{/if}
	</div>
</FormField>
