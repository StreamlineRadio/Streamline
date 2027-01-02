<script lang="ts">
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import type {
		LocalOutputState,
		OutputDevice,
		OutputStatus,
		PickFailure
	} from './local-output-state';

	interface Props {
		/** `undefined` until the host has published the output: the window says nothing of it until then. */
		output: LocalOutputState | undefined;
		/** Whether the app has an audio engine. Without one no output is ever published. */
		hasEngine?: boolean;
		/** The devices of the audio host. */
		devices: OutputDevice[];
		/** Why the last pick failed, until the next one. */
		pickFailure?: PickFailure | null;
		/** A promise that rejects tells the window the device didn't open. */
		onpick: (deviceId: string) => Promise<unknown>;
		onvolume: (volume: number) => void;
	}

	const {
		output,
		hasEngine = true,
		devices,
		pickFailure = null,
		onpick,
		onvolume
	}: Props = $props();

	/** The value of the entry that stands for no device, or for one that is missing. */
	const NO_DEVICE = '';

	const pickFailureText: Record<PickFailure, () => string> = {
		noEngine: m.local_output_no_engine,
		notFound: m.local_output_pick_not_found,
		unsupported: m.local_output_pick_unsupported,
		failed: m.local_output_pick_failed,
		tooManyDevices: m.local_output_pick_too_many
	};

	/**
	 * What the list shows while its popup may be open. WebKit leaves an open popup as it was and
	 * picks by place, so in a list that changed under it a click would pick another device.
	 */
	let held = $state.raw<Pick<Props, 'output' | 'devices'> | null>(null);
	let popupTookFocus = false;
	let selectElement: HTMLSelectElement;
	const list = $derived(held ?? { output, devices });

	const deviceLabel = $derived(list.output?.deviceName ?? list.output?.deviceId ?? '');
	const isListed = $derived(list.devices.some((device) => device.id === list.output?.deviceId));
	/** A missing device gets an entry of its own, so picking it again once it is back is a change. */
	const selected = $derived(
		list.output?.status === 'open' && list.output.deviceId !== null
			? list.output.deviceId
			: NO_DEVICE
	);
	const statusTexts: Record<OutputStatus, () => string> = {
		opening: m.local_output_status_opening,
		open: () => '',
		missing: m.local_output_status_missing,
		none: () => (devices.length > 0 ? m.local_output_status_pick() : m.local_output_status_none())
	};
	const statusText = $derived(
		!output
			? hasEngine
				? ''
				: m.local_output_no_engine()
			: pickFailure
				? pickFailureText[pickFailure]()
				: statusTexts[output.status]()
	);
	const volume = $derived(output?.volume ?? 1);
	const volumeLabel = $derived(
		volume === 0
			? m.local_output_volume_silent()
			: m.local_output_volume_db({
					decibels: new Intl.NumberFormat(getLocale(), {
						minimumFractionDigits: 1,
						maximumFractionDigits: 1,
						signDisplay: 'exceptZero'
					}).format(20 * Math.log10(volume))
				})
	);

	function hold() {
		held = { output, devices };
		popupTookFocus = false;
	}

	function release() {
		held = null;
	}

	/** After a key or when the focus goes. The popup has the focus while it is open. */
	function releaseWithoutPopup() {
		if (document.hasFocus()) release();
	}

	/**
	 * Chromium leaves the focus where it is, and says nothing of a click that closes the popup. The
	 * page hears of the mouse again after that.
	 */
	function releaseClosed() {
		if (held && CSS.supports('selector(:open)') && !selectElement.matches(':open')) release();
	}

	function pick(select: HTMLSelectElement) {
		onpick(select.value).catch(() => {
			select.value = selected;
		});
		release();
	}
</script>

<svelte:window
	onblur={() => (popupTookFocus = true)}
	onfocus={() => {
		if (popupTookFocus) release();
	}}
	onpointermove={releaseClosed}
/>

<div class="flex h-full flex-col gap-2 overflow-y-auto p-3" data-local-output>
	<label class="flex flex-col gap-1">
		<span class="form-field-label">{m.local_output_device()}</span>
		<select
			bind:this={selectElement}
			class="form-input truncate pr-7"
			value={selected}
			disabled={!list.output || (list.devices.length === 0 && list.output.status !== 'open')}
			onmousedown={(event) => {
				if (event.button === 0) hold();
			}}
			onkeydown={hold}
			onkeyup={releaseWithoutPopup}
			onblur={releaseWithoutPopup}
			onchange={(event) => pick(event.currentTarget)}
		>
			{#if list.output?.status === 'missing'}
				<option value={NO_DEVICE} disabled>
					{m.local_output_device_missing({ device: deviceLabel })}
				</option>
			{:else if list.output?.status === 'open' && !isListed}
				<option value={list.output.deviceId}>{deviceLabel}</option>
			{:else if list.output?.status !== 'open'}
				<option value={NO_DEVICE} disabled>
					{list.output || !hasEngine ? m.local_output_device_none() : '\u00a0'}
				</option>
			{/if}
			{#each list.devices as device (device.id)}
				<option value={device.id}>
					{device.isDefault ? m.local_output_device_default({ device: device.name }) : device.name}
				</option>
			{/each}
		</select>
	</label>
	<p
		class={[
			'h-4 shrink-0 truncate text-xs',
			output?.status === 'open' && !pickFailure ? 'text-primary-300' : 'text-warning-300'
		]}
		title={statusText}
		role="status"
		data-testid="local-output-status"
	>
		{statusText}
	</p>
	<label class="flex items-center gap-2">
		<span class="shrink-0 form-field-label">{m.local_output_volume()}</span>
		<input
			type="range"
			min="0"
			max="1"
			step="0.01"
			value={volume}
			disabled={!output}
			aria-label={m.local_output_volume()}
			class="min-w-0 flex-1 accent-secondary-600"
			oninput={(event) => onvolume(Number(event.currentTarget.value))}
		/>
		<span
			class="w-14 shrink-0 text-right text-xs text-primary-200 tabular-nums"
			data-testid="local-output-volume"
		>
			{volumeLabel}
		</span>
	</label>
</div>
