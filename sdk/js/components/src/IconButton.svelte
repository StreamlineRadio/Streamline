<script lang="ts">
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import type { IconDefinition } from '@fortawesome/fontawesome-svg-core';

	type ActiveVariant = 'secondary' | 'success' | 'danger';
	type Size = 'xs' | 'sm' | 'md';

	interface Props {
		icon: IconDefinition;
		title: string;
		onclick?: (event: MouseEvent) => void;
		onpointerdown?: (event: PointerEvent) => void;
		ondblclick?: (event: MouseEvent) => void;
		disabled?: boolean;
		active?: boolean;
		activeVariant?: ActiveVariant;
		destructive?: boolean;
		size?: Size;
	}

	const {
		icon,
		title,
		onclick,
		onpointerdown,
		ondblclick,
		disabled = false,
		active = false,
		activeVariant = 'secondary',
		destructive = false,
		size = 'md'
	}: Props = $props();
</script>

<button
	type="button"
	{title}
	aria-label={title}
	{disabled}
	{onclick}
	{onpointerdown}
	{ondblclick}
	class={[
		'flex items-center justify-center rounded border transition-colors disabled:cursor-not-allowed disabled:opacity-40',
		size === 'xs' ? 'h-6 w-6 text-xs' : size === 'sm' ? 'h-8 w-8 text-sm' : 'h-10 w-10 text-base',
		active
			? activeVariant === 'success'
				? 'border-success-700 bg-success-900 text-success-400 enabled:hover:border-success-600 enabled:hover:bg-success-800 enabled:hover:text-success-300'
				: activeVariant === 'danger'
					? 'border-danger-500 bg-danger-700 text-primary-50 enabled:hover:bg-danger-600'
					: 'border-secondary-600 bg-primary-800 text-secondary-400'
			: destructive
				? 'border-primary-700 bg-primary-800 text-primary-200 enabled:hover:border-danger-700 enabled:hover:bg-danger-950 enabled:hover:text-danger-400'
				: 'border-primary-700 bg-primary-800 text-primary-200 enabled:hover:border-primary-600 enabled:hover:bg-primary-700 enabled:hover:text-primary-50'
	]}
>
	<!-- svelte-fontawesome reads `icon` once, so a new icon needs a new component. -->
	{#key icon}
		<FontAwesomeIcon {icon} />
	{/key}
</button>
