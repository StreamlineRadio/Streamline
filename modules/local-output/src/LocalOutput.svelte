<script lang="ts">
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import type { LocalOutputState, OutputDevice, PickFailure } from './local-output-state';

	interface Props {
		/** `undefined` while the app has no audio engine. */
		output: LocalOutputState | undefined;
		/** The devices of the audio host, as of the last refresh. */
		devices: OutputDevice[];
		/** Why the last pick failed, until the next one. */
		pickFailure?: PickFailure | null;
		/** A promise that rejects tells the window the device didn't open. */
		onpick: (deviceId: string) => Promise<unknown>;
		onvolume: (volume: number) => void;
		/** The device list got the focus, so the devices are worth asking for again. */
		onrefresh: () => void;
	}

	const { output, devices, pickFailure = null, onpick, onvolume, onrefresh }: Props = $props();

	/** The value of the entry that stands for no device, or for one that is missing. */
	const NO_DEVICE = '';

	const pickFailureText: Record<PickFailure, () => string> = {
		noEngine: m.local_output_no_engine,
		notFound: m.local_output_pick_not_found,
		unsupported: m.local_output_pick_unsupported,
		failed: m.local_output_pick_failed,
		notSaved: m.local_output_pick_not_saved
	};

	const deviceLabel = $derived(output?.deviceName ?? output?.deviceId ?? '');
	const isListed = $derived(devices.some((device) => device.id === output?.deviceId));
	/** A missing device gets an entry of its own, so picking it again once it is back is a change. */
	const selected = $derived(
		output?.status === 'open' && output.deviceId !== null ? output.deviceId : NO_DEVICE
	);
	const statusText = $derived(
		!output
			? m.local_output_no_engine()
			: pickFailure
				? pickFailureText[pickFailure]()
				: output.status === 'missing'
					? m.local_output_status_missing()
					: output.status === 'none'
						? m.local_output_status_none()
						: ''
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

	function pick(list: HTMLSelectElement) {
		onpick(list.value).catch(() => {
			list.value = selected;
		});
	}
</script>

<div class="flex h-full flex-col gap-2 overflow-y-auto p-3" data-local-output>
	<label class="flex flex-col gap-1">
		<span class="form-field-label">{m.local_output_device()}</span>
		<select
			class="form-input truncate"
			value={selected}
			disabled={!output || (devices.length === 0 && output.status !== 'open')}
			onfocus={onrefresh}
			onchange={(event) => pick(event.currentTarget)}
		>
			{#if output?.status === 'missing'}
				<option value={NO_DEVICE} disabled>
					{m.local_output_device_missing({ device: deviceLabel })}
				</option>
			{:else if output?.status === 'open' && !isListed}
				<option value={output.deviceId}>{deviceLabel}</option>
			{:else if output?.status !== 'open'}
				<option value={NO_DEVICE} disabled>{m.local_output_device_none()}</option>
			{/if}
			{#each devices as device (device.id)}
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
