<script lang="ts">
	import { onMount, untrack } from 'svelte';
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
	import { IconButton, Modal, type ShowToast } from '@streamline/components';
	import { MasterLevel } from '@streamline/components/internal';
	import EncoderModal from './EncoderModal.svelte';
	import type { EncodersState } from './encoders-state.svelte';
	import { droppedSeconds, formatBytes, formatDuration, formatSeconds } from './format';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import PasswordModal from './PasswordModal.svelte';
	import type { EncoderStatus, EnteredPassword, SavedEncoder } from './types';
	import { failureText, stateText } from './words';

	/** `encodersState` is the same object in every Encoders window, so they all show the same. */
	const { encodersState, showToast }: { encodersState: EncodersState; showToast: ShowToast } =
		$props();
	const host = $derived(encodersState.host);

	/** The encoder the modal edits, or `null` to add one. Undefined while it is closed. */
	let editing = $state<SavedEncoder | null | undefined>(undefined);
	let deleting = $state<SavedEncoder | undefined>(undefined);
	/** The id of the encoder this window asks the password of. */
	let asking = $state<string | undefined>(undefined);
	const asked = $derived(
		asking !== undefined && encodersState.awaitingPassword.has(asking)
			? encodersState.encoders.find((encoder) => encoder.encoderId === asking)
			: undefined
	);
	const locale = getLocale();

	const isActive = (status: EncoderStatus | undefined) =>
		status?.state === 'connecting' || status?.state === 'live' || status?.state === 'reconnecting';
	const liveCount = $derived(
		encodersState.encoders.filter((encoder) => host.status(encoder.encoderId)?.state === 'live')
			.length
	);

	onMount(() => encodersState.reload());

	// Another window deleted what this one edits or asks to delete. Only the edit says so: nothing
	// was lost with the question.
	$effect(() => {
		const listed = new Set(encodersState.encoders.map((encoder) => encoder.encoderId));
		untrack(() => {
			if (editing && !listed.has(editing.encoderId)) {
				showToast({ kind: 'warning', text: m.encoders_edit_deleted({ name: editing.name }) });
				editing = undefined;
			}
			if (deleting && !listed.has(deleting.encoderId)) deleting = undefined;
		});
	});

	// Another window started the encoder with a password, or deleted it. Without this, a password that
	// is asked for there later would be asked for here too.
	$effect(() => {
		if (!asked) asking = undefined;
	});

	async function start(encoder: SavedEncoder) {
		const needsPassword = await encodersState.start(encoder);
		// The host may wait on the keychain. A dialog that opened meanwhile stays, and the card says it.
		const hasDialog = editing !== undefined || deleting !== undefined || asked !== undefined;
		if (needsPassword && !hasDialog) asking = encoder.encoderId;
	}

	async function startWithPassword(encoder: SavedEncoder, entered: EnteredPassword) {
		const needsPassword = await encodersState.start(encoder, entered);
		if (!needsPassword) asking = undefined;
		return needsPassword;
	}

	function cancelStart(encoder: SavedEncoder) {
		asking = undefined;
		showToast({ kind: 'info', text: m.encoders_password_cancelled({ name: encoder.name }) });
	}

	async function toggle(encoder: SavedEncoder) {
		if (isActive(host.status(encoder.encoderId))) await encodersState.stop(encoder.encoderId);
		else await start(encoder);
	}

	/** Starting an id that runs replaces its stream, so a saved edit takes effect right away. */
	async function restartIfActive(encoder: SavedEncoder) {
		if (isActive(host.status(encoder.encoderId))) await start(encoder);
	}

	async function confirmDelete(encoder: SavedEncoder) {
		deleting = undefined;
		await encodersState.remove(encoder.encoderId);
	}

	function closeModal() {
		editing = undefined;
		encodersState.reload();
	}

	function errorText(encoder: SavedEncoder, status: EncoderStatus | undefined) {
		const startError = encodersState.startErrors.get(encoder.encoderId);
		if (startError) return startError;
		if (status?.lastError && (status.state === 'failed' || status.state === 'reconnecting')) {
			return failureText(status.lastError, status.state === 'reconnecting' && status.hasBeenLive);
		}
		if (status?.state === 'stopped' && status.lastError === 'noPassword') {
			return failureText(status.lastError);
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

	const formatOf = (encoder: SavedEncoder) =>
		`MP3 · ${encoder.bitrateKbps} kbps · ${sampleRateKhz(encoder.sampleRate)} kHz · ${
			encoder.channels === 1 ? m.encoders_mono() : m.encoders_stereo()
		}`;

	const addressOf = (encoder: SavedEncoder) => `${encoder.host}:${encoder.port}${encoder.mount}`;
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

	<ul class="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto p-2" data-encoder-list>
		{#each encodersState.encoders as encoder (encoder.encoderId)}
			{@const status = host.status(encoder.encoderId)}
			{@const active = isActive(status)}
			{@const error = errorText(encoder, status)}
			{@const live = status?.state === 'live'}
			{@const stats = live && status ? statsOf(status) : []}
			{@const format = formatOf(encoder)}
			<li
				data-encoder-id={encoder.encoderId}
				data-state={status?.state ?? 'off'}
				class={[
					'flex flex-col gap-1 rounded border bg-primary-900 p-2',
					status?.state === 'live'
						? 'border-success-700'
						: active
							? 'border-warning-700'
							: status?.state === 'failed'
								? 'border-danger-700'
								: 'border-primary-700'
				]}
			>
				<div class="flex items-center gap-2">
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
					<span class="min-w-0 flex-1 truncate">
						<span class="text-sm font-semibold" title={`${format}\n${addressOf(encoder)}`}>
							{encoder.name}
						</span>
						<span
							data-slot="state"
							class={[
								'ml-1 text-[0.65rem] font-bold tracking-wider uppercase',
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
					</span>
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
				</div>
				<div
					data-slot="detail"
					title={error ??
						(live ? stats.map(({ label, value }) => `${label} ${value}`).join(' · ') : format)}
					class="h-4 overflow-hidden whitespace-nowrap"
				>
					{#if error}
						<p role="status" class="truncate text-xs text-danger-300 select-text">
							<FontAwesomeIcon icon={faTriangleExclamation} class="mr-1 inline-block" />{error}
						</p>
					{:else if live}
						<dl class="flex gap-x-3 font-mono text-[0.65rem] text-primary-300 tabular-nums">
							{#each stats as { label, value } (label)}
								<div class="flex shrink-0 gap-1">
									<dt>{label}</dt>
									<dd class="text-primary-100">{value}</dd>
								</div>
							{/each}
						</dl>
					{:else}
						<p class="truncate font-mono text-[0.65rem] text-primary-300">{format}</p>
					{/if}
				</div>
			</li>
		{:else}
			{#if encodersState.hasAnswer}
				<li class="flex h-full flex-col items-center justify-center gap-2 px-4 text-center">
					<FontAwesomeIcon icon={faTowerBroadcast} class="text-3xl text-primary-400" />
					<span class="text-sm font-medium text-primary-200">{m.encoders_empty_title()}</span>
					<span class="text-xs text-primary-300">{m.encoders_empty_hint()}</span>
				</li>
			{/if}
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

{#if asked}
	{@const encoder = asked}
	<PasswordModal
		encoderName={encoder.name}
		server={encoder}
		onStart={(entered) => startWithPassword(encoder, entered)}
		onCancel={() => cancelStart(encoder)}
	/>
{/if}

{#if deleting}
	{@const encoder = deleting}
	{@const active = isActive(host.status(encoder.encoderId))}
	<Modal
		title={m.encoders_delete_title({ name: encoder.name })}
		onClose={() => (deleting = undefined)}
	>
		<p class="text-primary-200">{m.encoders_delete_message()}</p>
		<!-- Another window can start the encoder meanwhile. The line keeps its room, so nothing moves. -->
		<p role="status" class="h-4 truncate text-xs text-warning-200">
			{active ? m.encoders_delete_stop_first() : ''}
		</p>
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
				disabled={active}
				class="rounded border border-danger-500 bg-danger-700 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-50 uppercase transition-colors enabled:hover:bg-danger-600 disabled:cursor-no-drop disabled:opacity-50"
			>
				{m.encoders_delete()}
			</button>
		{/snippet}
	</Modal>
{/if}
