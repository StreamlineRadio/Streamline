<script lang="ts">
	import { onMount } from 'svelte';
	import { SvelteMap } from 'svelte/reactivity';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import {
		faGear,
		faPlay,
		faPlus,
		faStop,
		faTowerBroadcast,
		faTrashCan,
		faTriangleExclamation
	} from '@fortawesome/free-solid-svg-icons';
	import { IconButton, MasterLevel, Modal } from '@streamline/components';
	import EncoderModal from './EncoderModal.svelte';
	import { droppedSeconds, formatBytes, formatDuration, formatSeconds } from './format';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import {
		isEncoderError,
		type EncoderStatus,
		type EncodersHost,
		type SavedEncoder
	} from './types';
	import { failureText, startErrorText, stateText } from './words';

	const { host }: { host: EncodersHost } = $props();

	let encoders = $state<SavedEncoder[]>([]);
	/** The encoder the modal edits, or `null` to add one. Undefined while it is closed. */
	let editing = $state<SavedEncoder | null | undefined>(undefined);
	let deleting = $state<SavedEncoder | undefined>(undefined);
	const startErrors = new SvelteMap<string, string>();
	const locale = getLocale();

	const isActive = (status: EncoderStatus | undefined) =>
		status?.state === 'connecting' || status?.state === 'live' || status?.state === 'reconnecting';
	const liveCount = $derived(
		encoders.filter((encoder) => host.status(encoder.encoderId)?.state === 'live').length
	);

	async function reload() {
		try {
			encoders = await host.list();
		} catch (err) {
			console.warn('cannot list the encoders', err);
		}
	}

	onMount(reload);

	async function start(encoder: SavedEncoder) {
		startErrors.delete(encoder.encoderId);
		try {
			await host.start($state.snapshot(encoder));
		} catch (err) {
			const text = isEncoderError(err) ? startErrorText(err) : m.encoders_start_failed();
			startErrors.set(encoder.encoderId, text);
		}
	}

	async function toggle(encoder: SavedEncoder) {
		if (isActive(host.status(encoder.encoderId))) {
			startErrors.delete(encoder.encoderId);
			await host.stop(encoder.encoderId).catch((err) => console.warn('cannot stop', err));
			return;
		}
		await start(encoder);
	}

	/** Starting an id that runs replaces its stream, so a saved edit takes effect right away. */
	async function restartIfActive(encoder: SavedEncoder) {
		if (isActive(host.status(encoder.encoderId))) await start(encoder);
	}

	async function confirmDelete(encoder: SavedEncoder) {
		deleting = undefined;
		try {
			await host.remove(encoder.encoderId);
		} catch (err) {
			console.warn('cannot delete the encoder', err);
		}
		await reload();
	}

	function closeModal() {
		editing = undefined;
		reload();
	}

	function errorText(encoder: SavedEncoder, status: EncoderStatus | undefined) {
		const startError = startErrors.get(encoder.encoderId);
		if (startError) return startError;
		if (status?.lastError && (status.state === 'failed' || status.state === 'reconnecting')) {
			return failureText(status.lastError, status.state === 'reconnecting' && status.hasBeenLive);
		}
		return undefined;
	}

	const statsOf = (status: EncoderStatus) => [
		{ label: m.encoders_stat_time(), value: formatDuration(status.secondsEncoded ?? 0) },
		{ label: m.encoders_stat_data(), value: formatBytes(status.bytes ?? 0, locale) },
		{
			label: m.encoders_stat_listeners(),
			value: String(status.listeners ?? m.encoders_stat_unknown())
		},
		{ label: m.encoders_stat_dropped(), value: formatSeconds(droppedSeconds(status), locale) }
	];

	const sampleRateKhz = (sampleRate: number) =>
		new Intl.NumberFormat(locale, { maximumFractionDigits: 2 }).format(sampleRate / 1000);
</script>

<div class="flex h-full flex-col overflow-hidden bg-primary-950 text-primary-100">
	<div
		class="flex shrink-0 items-center justify-between gap-2 border-b border-primary-800 px-2 py-1.5"
	>
		<div class="flex min-w-0 flex-1 items-center gap-2 self-stretch overflow-hidden px-1">
			<FontAwesomeIcon icon={faTowerBroadcast} class="shrink-0 text-primary-300" />
			<span class="flex min-w-0 shrink" title={m.encoders_input_level()}>
				<MasterLevel levels={host.masterLevel()} label={m.encoders_input_level()} />
			</span>
			<span data-slot="live-count" class="flex h-5 min-w-14 shrink-0 items-center">
				{#if liveCount > 0}
					<span
						class="rounded-full border border-success-700 bg-success-950 px-1.5 py-0.5 text-[0.65rem] font-bold tracking-wider whitespace-nowrap text-success-300 uppercase"
					>
						{m.encoders_live_count({ count: liveCount })}
					</span>
				{/if}
			</span>
		</div>
		<IconButton icon={faPlus} title={m.encoders_add()} size="sm" onclick={() => (editing = null)} />
	</div>

	<ul class="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto p-2">
		{#each encoders as encoder (encoder.encoderId)}
			{@const status = host.status(encoder.encoderId)}
			{@const active = isActive(status)}
			{@const error = errorText(encoder, status)}
			{@const stats = active && status ? statsOf(status) : []}
			<li
				data-encoder-id={encoder.encoderId}
				data-state={status?.state ?? 'off'}
				class={[
					'flex flex-wrap items-center gap-x-2 gap-y-1 rounded border bg-primary-900 p-2',
					status?.state === 'live'
						? 'border-success-700'
						: active
							? 'border-warning-700'
							: status?.state === 'failed'
								? 'border-danger-700'
								: 'border-primary-700'
				]}
			>
				<div class="flex min-w-40 flex-1 flex-col gap-0.5">
					<div class="flex min-w-0 items-center gap-2">
						<span
							class={[
								'h-2 w-2 shrink-0 rounded-full',
								status?.state === 'live'
									? 'bg-success-400'
									: active
										? 'bg-warning-400'
										: status?.state === 'failed'
											? 'bg-danger-400'
											: 'bg-primary-600'
							]}
						></span>
						<span class="truncate text-sm font-semibold">{encoder.name}</span>
						<span
							data-slot="state"
							class={[
								'shrink-0 text-[0.65rem] font-bold tracking-wider uppercase',
								status?.state === 'live'
									? 'text-success-300'
									: active
										? 'text-warning-300'
										: status?.state === 'failed'
											? 'text-danger-300'
											: 'text-primary-300'
							]}
						>
							{stateText(status?.state)}
						</span>
					</div>
					<div class="truncate font-mono text-[0.65rem] text-primary-300" translate="no">
						MP3 · {encoder.bitrateKbps} kbps · {sampleRateKhz(encoder.sampleRate)} kHz ·
						<span translate="yes">
							{encoder.channels === 1 ? m.encoders_mono() : m.encoders_stereo()}
						</span>
					</div>
					<div class="truncate font-mono text-[0.65rem] text-primary-300" translate="no">
						{encoder.host}:{encoder.port}{encoder.mount}
					</div>
					<div
						data-slot="stats"
						title={stats.map(({ label, value }) => `${label} ${value}`).join(' · ') || undefined}
						class="h-4 overflow-hidden"
					>
						{#if stats.length > 0}
							<dl class="flex gap-x-3 font-mono text-[0.65rem] text-primary-300 tabular-nums">
								{#each stats as { label, value } (label)}
									<div class="flex shrink-0 gap-1">
										<dt>{label}</dt>
										<dd class="text-primary-100">{value}</dd>
									</div>
								{/each}
							</dl>
						{/if}
					</div>
					<div
						data-slot="error"
						role="status"
						title={error}
						class="h-8 overflow-hidden text-xs text-danger-300"
					>
						{#if error}
							<p class="line-clamp-2">
								<FontAwesomeIcon icon={faTriangleExclamation} class="mr-1 inline-block" />{error}
							</p>
						{/if}
					</div>
				</div>
				<div class="flex shrink-0 items-center gap-1">
					<IconButton
						icon={active ? faStop : faPlay}
						title={active ? m.encoders_stop() : m.encoders_start()}
						onclick={() => toggle(encoder)}
						{active}
						activeVariant="danger"
						size="sm"
					/>
					<IconButton
						icon={faGear}
						title={m.encoders_edit()}
						onclick={() => (editing = encoder)}
						size="sm"
					/>
					<IconButton
						icon={faTrashCan}
						title={active ? m.encoders_delete_stop_first() : m.encoders_delete()}
						onclick={() => (deleting = encoder)}
						disabled={active}
						destructive
						size="sm"
					/>
				</div>
			</li>
		{:else}
			<li class="flex h-full flex-col items-center justify-center gap-2 px-4 text-center">
				<FontAwesomeIcon icon={faTowerBroadcast} class="text-3xl text-primary-400" />
				<span class="text-sm font-medium text-primary-200">{m.encoders_empty_title()}</span>
				<span class="text-xs text-primary-300">{m.encoders_empty_hint()}</span>
			</li>
		{/each}
	</ul>
</div>

{#if editing !== undefined}
	<EncoderModal
		{host}
		encoder={editing ?? undefined}
		running={editing !== null && isActive(host.status(editing.encoderId))}
		onSaved={restartIfActive}
		onClose={closeModal}
	/>
{/if}

{#if deleting}
	{@const encoder = deleting}
	<Modal
		title={m.encoders_delete_title({ name: encoder.name })}
		onClose={() => (deleting = undefined)}
	>
		<p class="text-primary-200">{m.encoders_delete_message()}</p>
		{#snippet actions()}
			<button
				type="button"
				onclick={() => (deleting = undefined)}
				class="rounded border border-primary-700 bg-primary-800 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-100 uppercase transition-colors hover:border-primary-600 hover:bg-primary-700"
			>
				{m.encoders_cancel()}
			</button>
			<button
				type="button"
				onclick={() => confirmDelete(encoder)}
				class="rounded border border-danger-500 bg-danger-700 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-50 uppercase transition-colors hover:bg-danger-600"
			>
				{m.encoders_delete()}
			</button>
		{/snippet}
	</Modal>
{/if}
