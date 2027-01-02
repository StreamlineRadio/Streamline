<script lang="ts">
	import { onDestroy, onMount, tick, untrack } from 'svelte';
	import { faTowerBroadcast } from '@fortawesome/free-solid-svg-icons';
	import { Modal, NumberField, SelectField, TextField } from '@streamline/components';
	import { BitrateField, getWindowDialogs, SampleRateField } from '@streamline/components/internal';
	import { m } from './paraglide/messages.js';
	import {
		hasKind,
		isEncoderError,
		type EncodersHost,
		type SavedEncoder,
		type SecretFallback,
		type StreamServer
	} from './types';
	import { isSameServer, serverOf, takesPasswordOf } from './server';
	import { fieldErrorText } from './words';

	interface Props {
		host: EncodersHost;
		/** Leave it out to add a new encoder. */
		encoder?: SavedEncoder;
		running?: boolean;
		/** Called once the config and its new password, if any, are stored. */
		onSaved?: (encoder: SavedEncoder) => void;
		onClose: () => void;
	}
	const { host, encoder, running = false, onSaved, onClose }: Props = $props();
	const windowDialogs = getWindowDialogs();

	const FORM_FIELDS = new Set([
		'name',
		'host',
		'port',
		'mount',
		'username',
		'bitrateKbps',
		'sampleRate',
		'channels',
		'streamName',
		'description',
		'genre',
		'url'
	]);
	const MP3_SAMPLE_RATES = [22050, 32000, 44100, 48000];
	/** How long the host holds a yes (`YES_COUNTS_FOR` in `streamline_core::secrets`). */
	const YES_COUNTS_FOR_MS = 10 * 60 * 1000;
	const fallbackChoices: { fallback: SecretFallback; label: string; hint: string }[] = [
		{
			fallback: 'askAtStart',
			label: m.encoders_no_keychain_dont_save(),
			hint: m.encoders_no_keychain_dont_save_hint()
		},
		{
			fallback: 'localFile',
			label: m.encoders_no_keychain_local_file(),
			hint: m.encoders_no_keychain_local_file_hint()
		}
	];

	const initial = untrack(() => encoder);
	const encoderId = initial?.encoderId ?? crypto.randomUUID();

	let name = $state(initial?.name ?? '');
	let serverHost = $state(initial?.host ?? '');
	let port = $state(initial?.port ?? 8000);
	let tls = $state(initial?.tls ?? false);
	let mount = $state(initial?.mount ?? '/stream');
	let username = $state(initial?.username ?? 'source');
	let password = $state('');
	let bitrateKbps = $state(initial?.bitrateKbps ?? 128);
	let sampleRate = $state(initial?.sampleRate ?? 44100);
	let channels = $state(initial?.channels ?? 2);
	let streamName = $state(initial?.streamName ?? '');
	let description = $state(initial?.description ?? '');
	let genre = $state(initial?.genre ?? '');
	let url = $state(initial?.url ?? '');
	let publicListing = $state(initial?.publicListing ?? false);

	/**
	 * The server the stored password is for, as the host says: `null` when there is none, undefined
	 * until the host has answered. The host sends it to no other server.
	 */
	let storedFor = $state.raw<StreamServer | null | undefined>(initial ? undefined : null);
	/**
	 * The server the user said yes to in the message of the system: the host holds that yes, and
	 * moves the stored password to the server at the save of this encoder with it. Nothing has moved
	 * before that.
	 */
	let approvedFor = $state.raw<StreamServer | null>(null);
	const formServer = $derived<StreamServer>({ host: serverHost.trim(), port, tls });
	const isApproved = $derived(approvedFor !== null && isSameServer(formServer, approvedFor));
	const keepsPassword = $derived(
		storedFor != null && (isApproved || takesPasswordOf(formServer, storedFor))
	);
	const canAsk = $derived(
		storedFor != null &&
			!keepsPassword &&
			formServer.host !== '' &&
			Number.isInteger(port) &&
			port >= 1 &&
			port <= 65535
	);
	let isBusy = $state(false);
	/** The question of the host is open: whether the stored password may go to the server of the form. */
	let isAsking = $state(false);
	/** The encoder that is saved while the keychain question is open. */
	let fallbackFor = $state.raw<SavedEncoder | undefined>(undefined);
	let fieldErrors = $state<Record<string, string>>({});
	let formError = $state('');
	let saveButton: HTMLButtonElement | undefined;

	const passwordPlaceholder = $derived.by(() => {
		if (storedFor === undefined) return '';
		return keepsPassword
			? m.encoders_field_password_unchanged()
			: m.encoders_field_password_asked_at_start();
	});

	onMount(async () => {
		if (!initial) return;
		try {
			storedFor = await host.passwordServer(encoderId);
		} catch {
			storedFor = null;
		}
	});

	// The yes lapses with the server of the form, after its time, and when the dialog goes. The host
	// only takes a yes away on this call, so there is nothing to do when it can't be reached.
	function dropApproval() {
		if (approvedFor === null) return;
		approvedFor = null;
		host.cancelPasswordForServer(encoderId).catch(() => {});
	}

	$effect(() => {
		if (approvedFor !== null && !isApproved) dropApproval();
	});
	$effect(() => {
		if (approvedFor === null) return;
		const timer = setTimeout(dropApproval, YES_COUNTS_FOR_MS);
		return () => clearTimeout(timer);
	});
	onDestroy(dropApproval);

	const optional = (text: string) => (text.trim() === '' ? null : text.trim());

	function draft(): SavedEncoder {
		return {
			name: name.trim(),
			encoderId,
			bitrateKbps,
			sampleRate,
			channels,
			input: initial?.input,
			host: serverHost.trim(),
			// The host reads the port as 16 bits and can't name the field of a number past that, so it
			// gets 0, which it refuses at the port field.
			port: port >= 0 && port <= 65535 ? port : 0,
			tls,
			mount: mount.trim(),
			username: optional(username),
			publicListing,
			streamName: optional(streamName),
			description: optional(description),
			genre: optional(genre),
			url: optional(url)
		};
	}

	function showSaveError(err: unknown) {
		if (!isEncoderError(err) || err.kind !== 'invalid') {
			formError = m.encoders_error_not_saved();
			return;
		}
		const shown: Record<string, string> = {};
		for (const { field, error } of err.fields) {
			if (FORM_FIELDS.has(field)) shown[field] ??= fieldErrorText(error);
			else formError = m.encoders_error_not_saved();
		}
		fieldErrors = shown;
	}

	// The host asks the user in a message of the system, so a script in this window can't say yes.
	async function useStoredPassword() {
		if (isAsking || !canAsk) return;
		const asked = serverOf(formServer);
		formError = '';
		isAsking = true;
		// Asking takes the yes of before away, also when the answer is no.
		approvedFor = null;
		try {
			if (await host.usePasswordForServer(encoderId, asked)) approvedFor = asked;
		} catch {
			formError = m.encoders_error_password_not_moved();
		} finally {
			isAsking = false;
		}
	}

	async function save() {
		fieldErrors = {};
		formError = '';
		isBusy = true;
		try {
			const saved = draft();
			await host.save(saved);
			// The host used the yes at this save, or dropped it.
			approvedFor = null;
			await storePassword(saved);
		} catch (err) {
			showSaveError(err);
		} finally {
			await endSave();
		}
	}

	// A save that was refused leaves the dialog open, and the focus goes to what is wrong. Chromium
	// drops it from Save once Save is disabled.
	async function endSave() {
		isBusy = false;
		if (formError === '' && Object.keys(fieldErrors).length === 0) return;
		await tick();
		const dialog = saveButton?.closest('[role="dialog"]');
		const active = document.activeElement;
		const isInDialog =
			dialog?.contains(active) ||
			(active === document.body && (windowDialogs?.isInFocus() ?? true));
		// The user has gone to another window meanwhile, maybe to a part of it that takes no focus.
		if (!dialog || !isInDialog) return;
		(dialog.querySelector<HTMLElement>('[aria-invalid="true"]') ?? saveButton)?.focus();
	}

	// A save that is under way can't be undone, so the modal stays until it is done.
	function close() {
		if (isBusy) return;
		dropApproval();
		onClose();
	}

	function finish(saved: SavedEncoder) {
		onSaved?.(saved);
		onClose();
	}

	// The password goes to the host and is then dropped: the module never reads one back.
	async function storePassword(saved: SavedEncoder) {
		if (password === '') {
			finish(saved);
			return;
		}
		try {
			await host.storePassword(encoderId, serverOf(saved), password);
			storedFor = serverOf(saved);
			password = '';
			finish(saved);
		} catch (err) {
			if (hasKind(err) && err.kind === 'noKeychain') fallbackFor = saved;
			else await keepInMemory(saved);
		}
	}

	// The settings are saved, so the stream goes on with the new password from memory, and the host
	// tells the user it has to be entered again after a restart.
	async function keepInMemory(saved: SavedEncoder) {
		try {
			await host.keepPasswordInMemory(encoderId, serverOf(saved), password);
		} catch {
			password = '';
			fieldErrors = { password: m.encoders_error_password_not_saved() };
			return;
		}
		storedFor = serverOf(saved);
		password = '';
		finish(saved);
	}

	async function cancelFallback(saved: SavedEncoder) {
		fallbackFor = undefined;
		isBusy = true;
		try {
			await keepInMemory(saved);
		} finally {
			await endSave();
		}
	}

	async function chooseFallback(saved: SavedEncoder, fallback: SecretFallback) {
		fallbackFor = undefined;
		isBusy = true;
		try {
			await host.chooseFallback(fallback);
			await storePassword(saved);
		} catch {
			await keepInMemory(saved);
		} finally {
			await endSave();
		}
	}
</script>

<Modal
	title={name.trim() || m.encoders_modal_untitled()}
	eyebrow={initial ? m.encoders_modal_edit() : m.encoders_modal_new()}
	icon={faTowerBroadcast}
	width="34rem"
	onClose={close}
>
	<TextField
		label={m.encoders_field_name()}
		bind:value={name}
		placeholder={m.encoders_field_name_placeholder()}
		error={fieldErrors.name}
	/>

	<section class="flex flex-col gap-2">
		<span class="form-section-label">{m.encoders_section_server()}</span>
		<div class="grid grid-cols-[minmax(0,1fr)_5.5rem] gap-2">
			<TextField label={m.encoders_field_host()} bind:value={serverHost} error={fieldErrors.host} />
			<NumberField
				label={m.encoders_field_port()}
				bind:value={port}
				error={fieldErrors.port}
				errorBelow="end"
			/>
		</div>
		<label class="flex items-center gap-2 text-xs text-primary-200">
			<input
				type="checkbox"
				bind:checked={tls}
				class="rounded border-primary-400 bg-primary-900 text-secondary-600 focus:ring-secondary-500"
			/>
			{m.encoders_field_tls()}
		</label>
		<TextField label={m.encoders_field_mount()} bind:value={mount} mono error={fieldErrors.mount} />
		<div class="grid grid-cols-2 gap-2">
			<TextField
				label={m.encoders_field_username()}
				bind:value={username}
				error={fieldErrors.username}
			/>
			<TextField
				label={m.encoders_field_password()}
				type="password"
				bind:value={password}
				placeholder={passwordPlaceholder}
				error={fieldErrors.password}
				errorBelow="end"
			/>
		</div>
		{#if initial}
			<!-- The button and its answer come and go in their own room, so nothing moves. -->
			<div data-slot="stored-password" class="flex h-6 items-center justify-end">
				{#if isApproved}
					<p
						role="status"
						title={m.encoders_stored_password_will_be_used()}
						class="min-w-0 truncate text-xs text-primary-200"
					>
						{m.encoders_stored_password_will_be_used()}
					</p>
				{:else if canAsk}
					<button
						type="button"
						onclick={useStoredPassword}
						disabled={isAsking}
						class="text-xs text-secondary-300 underline decoration-secondary-600 underline-offset-2 transition-colors hover:text-secondary-200 disabled:opacity-50"
					>
						{m.encoders_use_stored_password()}
					</button>
				{/if}
			</div>
		{/if}
	</section>

	<section class="flex flex-col gap-2">
		<span class="form-section-label">{m.encoders_section_audio()}</span>
		<div class="grid grid-cols-3 gap-2">
			<BitrateField
				label={m.encoders_field_bitrate()}
				bind:value={bitrateKbps}
				error={fieldErrors.bitrateKbps}
				errorBelow="start"
			/>
			<SampleRateField
				label={m.encoders_field_sample_rate()}
				bind:value={sampleRate}
				options={MP3_SAMPLE_RATES}
				error={fieldErrors.sampleRate}
				errorBelow="end"
			/>
			<SelectField
				label={m.encoders_field_channels()}
				bind:value={channels}
				error={fieldErrors.channels}
				errorBelow="end"
			>
				<option value={1}>{m.encoders_mono()}</option>
				<option value={2}>{m.encoders_stereo()}</option>
			</SelectField>
		</div>
	</section>

	<section class="flex flex-col gap-2">
		<span class="form-section-label">{m.encoders_section_station()}</span>
		<div class="grid grid-cols-2 gap-2">
			<TextField
				label={m.encoders_field_stream_name()}
				bind:value={streamName}
				error={fieldErrors.streamName}
			/>
			<TextField label={m.encoders_field_genre()} bind:value={genre} error={fieldErrors.genre} />
		</div>
		<TextField
			label={m.encoders_field_description()}
			bind:value={description}
			error={fieldErrors.description}
		/>
		<TextField label={m.encoders_field_url()} bind:value={url} error={fieldErrors.url} />
		<label class="flex items-center gap-2 text-xs text-primary-200">
			<input
				type="checkbox"
				bind:checked={publicListing}
				class="rounded border-primary-400 bg-primary-900 text-secondary-600 focus:ring-secondary-500"
			/>
			{m.encoders_field_public_listing()}
		</label>
	</section>

	{#snippet actions()}
		<div data-slot="message" class="mr-auto flex h-8 min-w-0 flex-1 items-center text-xs">
			{#if formError}
				<p role="alert" title={formError} class="line-clamp-2 text-danger-300 select-text">
					{formError}
				</p>
			{:else if running}
				<p title={m.encoders_modal_running_note()} class="line-clamp-2 text-warning-200">
					{m.encoders_modal_running_note()}
				</p>
			{/if}
		</div>
		<button
			type="button"
			onclick={close}
			disabled={isBusy}
			class="rounded border border-primary-700 bg-primary-800 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-100 uppercase transition-colors hover:border-primary-600 hover:bg-primary-700 disabled:opacity-50"
		>
			{m.encoders_cancel()}
		</button>
		<button
			bind:this={saveButton}
			type="button"
			onclick={save}
			disabled={isBusy || isAsking}
			class="rounded border border-secondary-600 bg-secondary-700 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-50 uppercase transition-colors hover:border-secondary-500 hover:bg-secondary-600 disabled:opacity-50"
		>
			{m.encoders_save()}
		</button>
	{/snippet}
</Modal>

{#if fallbackFor}
	{@const saved = fallbackFor}
	{@const cancel = () => cancelFallback(saved)}
	<Modal title={m.encoders_no_keychain_title()} onClose={cancel}>
		<p class="text-primary-200">{m.encoders_no_keychain_message()}</p>
		{#each fallbackChoices as choice (choice.fallback)}
			<button
				type="button"
				onclick={() => chooseFallback(saved, choice.fallback)}
				class="flex flex-col gap-0.5 rounded border border-primary-700 bg-primary-900 px-3 py-2 text-left transition-colors hover:border-secondary-600"
			>
				<span class="text-sm font-semibold text-primary-100">{choice.label}</span>
				<span class="text-xs text-primary-300">{choice.hint}</span>
			</button>
		{/each}
		{#snippet actions()}
			<button
				type="button"
				onclick={cancel}
				class="rounded border border-primary-700 bg-primary-800 px-4 py-1.5 text-xs font-bold tracking-[0.18em] text-primary-100 uppercase transition-colors hover:border-primary-600 hover:bg-primary-700"
				{@attach (button) => button.focus()}
			>
				{m.encoders_cancel()}
			</button>
		{/snippet}
	</Modal>
{/if}
