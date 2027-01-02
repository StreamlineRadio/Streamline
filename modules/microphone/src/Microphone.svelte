<script lang="ts">
	import type { Snippet } from 'svelte';
	import {
		faHeadphones,
		faLock,
		faLockOpen,
		faRotateLeft
	} from '@fortawesome/free-solid-svg-icons';
	import { FontAwesomeIcon } from '@fortawesome/svelte-fontawesome';
	import { IconButton } from '@streamline/components';
	import { SteadyList } from '@streamline/components/internal';
	import { MAX_GAIN_DB, type MicrophoneChoices } from './microphone-choices';
	import {
		deviceLabel,
		listedDevice,
		type InputDevice,
		type MicrophoneState
	} from './microphone-state';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import TalkButton from './TalkButton.svelte';

	/** Why the user doesn't hear the microphone in the Local Output for it. */
	type Unheard = 'closed' | 'missing' | 'none';

	interface Props {
		/** `undefined` until the host has published the microphone: the window says nothing of it until then. */
		microphone: MicrophoneState | undefined;
		choices: MicrophoneChoices;
		/** Whether the app has an audio engine. Without one no microphone is ever published. */
		hasEngine?: boolean;
		/** The devices of the audio host. */
		devices: InputDevice[];
		unheard?: Unheard | null;
		/** The level meter of the microphone. */
		meter?: Snippet;
		onchoose: (changes: Partial<MicrophoneChoices>) => void;
		ontalk: (isDown: boolean) => void;
		onlock: (locked: boolean) => void;
	}

	const {
		microphone,
		choices,
		hasEngine = true,
		devices,
		unheard = null,
		meter,
		onchoose,
		ontalk,
		onlock
	}: Props = $props();

	/** The value of the entry for the default microphone. */
	const DEFAULT_DEVICE = '';
	/** The lowest place of the slider, which is silence. */
	const SILENCE_DB = -40;
	const sideLabel = 'text-[0.5rem] leading-none tracking-widest text-primary-400 uppercase';

	let gainTrackHeight = $state(0);
	const isPublished = $derived(microphone !== undefined);
	const openDeviceId = $derived(microphone?.deviceId);
	const openDeviceLabel = $derived(microphone ? deviceLabel(microphone) : '');
	const isMissing = $derived(microphone?.status === 'missing');
	const list = new SteadyList(() => ({
		isPublished,
		isMissing,
		openDeviceId,
		openDeviceLabel,
		devices,
		deviceId: choices.deviceId
	}));
	const shown = $derived(list.shown);
	const defaultDevice = $derived(shown.devices.find((device) => device.isDefault));
	/** The one that the user picked, while the audio host doesn't list it. */
	const unlistedDeviceId = $derived(
		shown.devices.some((device) => device.id === shown.deviceId) ? null : shown.deviceId
	);

	const isLive = $derived(microphone?.isLive === true);
	const isLocked = $derived(microphone?.isLocked === true);
	const isDenied = $derived(microphone?.status === 'denied');
	/** Its device gives nothing, but is still open. The host gives it a second before it closes it. */
	const isStalled = $derived(microphone?.status === 'missing' && microphone.channelCount !== null);
	const canTalk = $derived(
		microphone?.status === 'open' || microphone?.status === 'opening' || isStalled
	);

	const unheardTexts: Record<Unheard, () => string> = {
		closed: m.microphone_unheard_closed,
		missing: m.microphone_unheard_missing,
		none: m.microphone_unheard_none
	};
	const problem = $derived.by(() => {
		if (!microphone) return hasEngine ? '' : m.microphone_no_engine();
		if (microphone.status === 'denied') return m.microphone_status_denied();
		if (microphone.status === 'missing') {
			if (isLive) return m.microphone_status_missing_live();
			if (!isStalled && listedDevice(microphone, devices)) return m.microphone_status_unopened();
			return microphone.deviceId === null
				? m.microphone_status_none()
				: m.microphone_status_missing();
		}
		return choices.selfMonitor && unheard ? unheardTexts[unheard]() : '';
	});
	const talkText = $derived.by(() => {
		if (!microphone) return '';
		if (isLocked) return m.microphone_status_locked();
		if (isLive) return m.microphone_status_held();
		return microphone.status === 'opening'
			? m.microphone_status_opening()
			: m.microphone_status_off_air();
	});
	const statusText = $derived(problem || talkText);

	const gainLabel = $derived(
		choices.gainDb === null
			? m.microphone_gain_silent()
			: m.microphone_gain_db({
					decibels: new Intl.NumberFormat(getLocale(), {
						minimumFractionDigits: 1,
						maximumFractionDigits: 1,
						signDisplay: 'exceptZero'
					}).format(choices.gainDb)
				})
	);

	function pick(select: HTMLSelectElement) {
		onchoose({ deviceId: select.value === DEFAULT_DEVICE ? null : select.value });
		list.release();
	}

	function turnGain(position: number) {
		onchoose({ gainDb: position <= SILENCE_DB ? null : position });
	}
</script>

<div
	class="[container-type:size] flex h-full w-full overflow-hidden bg-primary-950 text-primary-100 select-none"
	data-microphone
>
	<div
		class="flex min-h-0 min-w-0 flex-1 flex-col gap-2 p-3 [@container(max-height:10rem)]:gap-1 [@container(max-height:10rem)]:p-1.5"
	>
		<div class="flex items-center gap-1.5">
			<select
				class="form-input min-w-0 flex-1 truncate py-1 pr-7 text-xs"
				aria-label={m.microphone_device()}
				value={shown.deviceId ?? DEFAULT_DEVICE}
				disabled={!shown.isPublished}
				onchange={(event) => pick(event.currentTarget)}
				{@attach list.watch}
			>
				<option value={DEFAULT_DEVICE}>
					{defaultDevice
						? m.microphone_device_default({ device: defaultDevice.name })
						: m.microphone_device_default_none()}
				</option>
				{#if unlistedDeviceId !== null}
					{@const device =
						shown.openDeviceId === unlistedDeviceId ? shown.openDeviceLabel : unlistedDeviceId}
					<option value={unlistedDeviceId}>
						{shown.isMissing ? m.microphone_device_missing({ device }) : device}
					</option>
				{/if}
				{#each shown.devices as device (device.id)}
					<option value={device.id}>{device.name}</option>
				{/each}
			</select>
			<IconButton
				icon={faHeadphones}
				title={choices.selfMonitor
					? m.microphone_hear_yourself_stop()
					: m.microphone_hear_yourself()}
				size="xs"
				active={choices.selfMonitor}
				disabled={!microphone}
				onclick={() => onchoose({ selfMonitor: !choices.selfMonitor })}
			/>
		</div>

		<!-- It always has the place of two lines, or of one in a low window, so nothing moves with its text. -->
		<p
			class={[
				'line-clamp-2 h-8 shrink-0 text-xs [@container(max-height:14rem)]:block [@container(max-height:14rem)]:h-4 [@container(max-height:14rem)]:truncate',
				problem ? 'text-warning-300' : isLive ? 'font-semibold text-danger-300' : 'text-primary-300'
			]}
			title={statusText}
			role="status"
			data-testid="microphone-status"
		>
			{statusText}
		</p>

		<div
			class="flex min-h-0 flex-1 flex-col items-center gap-3 [@container(max-height:14rem)]:flex-row [@container(max-height:14rem)]:gap-1.5"
		>
			{#if isDenied}
				<!-- There is nothing to hold or to lock then, so it has the place of both buttons. -->
				<div
					class="my-auto max-h-full w-full overflow-y-auto rounded border border-danger-500 bg-danger-950 p-2 text-xs wrap-anywhere text-danger-200 select-text [@container(max-height:10rem)]:p-1 [@container(max-height:10rem)]:text-[0.65rem]/tight"
					role="alert"
				>
					<p class="font-semibold">{m.microphone_denied_title()}</p>
					<p class="mt-1">{m.microphone_denied_help()}</p>
				</div>
			{:else}
				<div
					class="[container-type:size] grid min-h-0 min-w-0 flex-1 place-items-center self-stretch"
				>
					<TalkButton {isLive} {canTalk} ondown={() => ontalk(true)} onup={() => ontalk(false)} />
				</div>
				<button
					type="button"
					title={isLocked ? m.microphone_lock_off() : m.microphone_lock_on()}
					aria-label={isLocked ? m.microphone_lock_off() : m.microphone_lock_on()}
					aria-pressed={isLocked}
					disabled={!canTalk && !isLocked}
					onclick={() => onlock(!isLocked)}
					class={[
						'flex h-7 shrink-0 items-center gap-1.5 rounded-full border px-3 text-[0.65rem] font-bold tracking-[0.14em] uppercase transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-secondary-300 disabled:cursor-no-drop disabled:opacity-40 [@container(max-height:14rem)]:px-2',
						isLocked
							? 'border-danger-300 bg-danger-600 text-white hover:bg-danger-700'
							: 'border-primary-700 bg-primary-800 text-primary-200 enabled:hover:border-secondary-500 enabled:hover:text-primary-50'
					]}
				>
					{#key isLocked}
						<FontAwesomeIcon icon={isLocked ? faLock : faLockOpen} class="w-3.5" />
					{/key}
					<!-- Both words hold the width of the button. -->
					<span class="grid *:[grid-area:1/1] [@container(max-height:14rem)]:hidden">
						<span class={{ invisible: isLocked }}>{m.microphone_lock()}</span>
						<span class={{ invisible: !isLocked }}>{m.microphone_locked()}</span>
					</span>
				</button>
			{/if}
		</div>
	</div>

	<div class="flex gap-1.5 py-2 pr-1.5">
		<div class="flex w-10 flex-col items-center gap-1">
			<span class={sideLabel}>{m.microphone_gain_short()}</span>
			<span
				data-testid="microphone-gain"
				class="font-mono text-[0.5rem] leading-none whitespace-nowrap text-primary-200 tabular-nums"
			>
				{gainLabel}
			</span>
			<div class="relative min-h-0 w-5 flex-1" bind:clientHeight={gainTrackHeight}>
				<!-- Turned upright by hand: WebKitGTK ignores writing-mode on a range input. -->
				<input
					type="range"
					min={SILENCE_DB}
					max={MAX_GAIN_DB}
					step="0.5"
					value={choices.gainDb ?? SILENCE_DB}
					disabled={!microphone}
					aria-label={m.microphone_gain()}
					aria-orientation="vertical"
					aria-valuetext={gainLabel}
					class="absolute bottom-0 left-full h-5 origin-bottom-left -rotate-90 cursor-pointer accent-secondary-500 disabled:opacity-40"
					style:width="{gainTrackHeight}px"
					oninput={(event) => turnGain(event.currentTarget.valueAsNumber)}
					ondblclick={() => onchoose({ gainDb: 0 })}
				/>
			</div>
			<IconButton
				icon={faRotateLeft}
				title={m.microphone_gain_reset()}
				size="xs"
				disabled={!microphone}
				onclick={() => onchoose({ gainDb: 0 })}
			/>
		</div>
		{#if meter}
			<div class="flex w-3 flex-col gap-1">
				<span class={sideLabel}>{m.microphone_level_short()}</span>
				<div class="min-h-0 flex-1" data-testid="microphone-level">{@render meter()}</div>
			</div>
		{/if}
	</div>
</div>
