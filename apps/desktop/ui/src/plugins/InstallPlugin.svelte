<script lang="ts">
	import { Modal } from '@streamline/components';
	import {
		commands,
		type InstallRefusal,
		type OldFolderProblem,
		type OpenInstall_Serialize as OpenInstall,
		type StopReason,
		type VersionChange,
		type WindowSize
	} from '../lib/bindings';
	import { inLanguageOfApp } from '../lib/in-language';
	import { isolated } from '../modules/shown-text';
	import { m } from '../paraglide/messages.js';
	import { focusInPlace, isLeftOver } from './question-buttons';
	import { listOfNames } from './plugin-names';
	import PluginFacts from './PluginFacts.svelte';

	/**
	 * The window that installs a plugin or another version of it, from the first look at the file to how
	 * it went. It has the same size and the same places for everything in each step, whatever the plugin
	 * is.
	 */
	let {
		install,
		onAir,
		isOff,
		showsWindows,
		onopenwindow
	}: {
		install: OpenInstall;
		onAir: boolean;
		/** Whether the user turned the plugin off. An update leaves it that way. */
		isOff: boolean;
		/** False for a plugin that is off or hidden, which a window of it would be too. */
		showsWindows: boolean;
		/** Opens the window of the plugin, or brings the one it has to the front. */
		onopenwindow: (moduleId: string, size: WindowSize) => Promise<void>;
	} = $props();

	type Versions = { version: string; installed: string };
	const refusals: Record<InstallRefusal, (versions: Versions) => string> = {
		unreadable: m.plugin_install_refused_unreadable,
		notAPlugin: m.plugin_install_refused_not_a_plugin,
		tooLarge: m.plugin_install_refused_too_large,
		forbiddenFile: m.plugin_install_refused_forbidden_file,
		otherStreamline: m.plugin_install_refused_other_streamline,
		mistake: m.plugin_install_refused_mistake,
		reservedId: m.plugin_install_refused_reserved_id,
		alreadyInstalled: m.plugin_install_refused_already_installed,
		breaksInterface: m.plugin_update_refused_breaks_interface,
		doesNotRun: m.plugin_update_refused_does_not_run,
		oldFolder: m.plugin_install_refused_old_folder,
		notSaved: (versions) =>
			update ? m.plugin_update_refused_not_saved(versions) : m.plugin_install_refused_not_saved()
	};
	/** Why the folder in the way is still there, and what the user can do. */
	const oldFolderProblems: Record<OldFolderProblem, (system: { reason: string }) => string> = {
		inUse: m.plugin_install_old_folder_in_use,
		noRights: m.plugin_install_old_folder_no_rights,
		other: m.plugin_install_old_folder_other
	};
	const stopMessages: Record<StopReason, () => string> = {
		crashed: m.module_crashed,
		hung: m.module_hung,
		flooded: m.module_flooded,
		suspected: m.module_suspected,
		changed: m.module_changed,
		failed: m.module_load_failed,
		untested: m.module_untested,
		notInstalled: m.module_not_installed,
		interfaceMissing: m.plugin_install_needs_module,
		interfaceClash: m.plugin_install_clash,
		appTooOld: m.plugin_install_app_too_old
	};
	/** Why an update isn't done. The version that stays runs, so these are only about the other one. */
	const updateStopMessages: Record<StopReason, () => string> = {
		crashed: m.plugin_update_crashed,
		hung: m.plugin_update_hung,
		flooded: m.plugin_update_flooded,
		suspected: m.plugin_update_suspected,
		changed: m.plugin_update_failed,
		failed: m.plugin_update_failed,
		untested: m.plugin_update_untested,
		notInstalled: m.plugin_update_failed,
		interfaceMissing: m.plugin_update_needs_module,
		interfaceClash: m.plugin_update_clash,
		appTooOld: m.plugin_update_app_too_old
	};
	const updateQuestions: Record<VersionChange, (versions: Versions) => string> = {
		newer: m.plugin_update_newer,
		older: m.plugin_go_back_question,
		same: m.plugin_update_same
	};
	const updateLabels: Record<VersionChange, () => string> = {
		newer: m.plugin_update_confirm,
		older: m.plugin_go_back_confirm,
		same: m.plugin_update_replace
	};
	/** Shorter than this nobody reads a question. */
	const MINIMUM_LOOK_MS = 500;

	const plugin = $derived(install.plugin);
	const step = $derived(install.step);
	const update = $derived(install.update);
	const versions = $derived({
		version: plugin?.version ?? '',
		installed:
			update?.installedVersion ?? (step.kind === 'refused' ? step.installedVersion : null) ?? ''
	});
	/** For an update whose package names another maker than the installed one. */
	const otherMaker = $derived(
		plugin && update?.installedAuthor
			? m.plugin_update_other_maker({
					maker: isolated(plugin.author.trim()),
					installed: isolated(update.installedAuthor)
				})
			: null
	);
	/** The one refusal of an update that comes without a question. */
	const breaksInterface = $derived(step.kind === 'refused' && step.reason === 'breaksInterface');
	const title = $derived(
		!update && !breaksInterface
			? m.plugin_install_title()
			: update?.change === 'older'
				? m.plugin_go_back_title()
				: m.plugin_update_title()
	);
	const facts = $derived([
		{ label: m.plugin_install_name(), value: plugin && inLanguageOfApp(plugin.name) },
		{ label: m.plugin_install_version(), value: plugin?.version },
		{ label: m.plugin_install_author(), value: plugin?.author },
		{ label: m.plugin_install_homepage(), value: plugin?.homepage },
		{ label: m.plugin_install_id(), value: plugin?.moduleId },
		{ label: m.plugin_install_file(), value: install.file }
	]);

	const isInstalled = $derived(
		step.kind === 'installed' || (step.kind === 'refused' && step.reason === 'alreadyInstalled')
	);
	const canOpenWindow = $derived(isInstalled && showsWindows && !!plugin?.windowSize);
	const isAsking = $derived(step.kind === 'asking');
	const confirmLabel = $derived(
		update ? updateLabels[update.change]() : m.plugin_install_confirm()
	);
	const isDowngrade = $derived(update?.change === 'older' && !isInstalled);
	/** Before the question the button shows what is to come, and it holds the focus while it installs. */
	const hasAction = $derived(
		canOpenWindow || ['checking', 'asking', 'installing'].includes(step.kind)
	);

	let windowFailed = $state(false);
	let closeButton = $state<HTMLButtonElement>();
	let actionButton = $state<HTMLButtonElement>();

	let askedAt = 0;
	$effect(() => {
		if (!isAsking) return;
		askedAt = performance.now();
		focusInPlace(closeButton);
	});

	$effect(() => {
		if (!hasAction && document.activeElement === actionButton) focusInPlace(closeButton);
	});

	function close() {
		commands
			.pluginInstallClose(install.id)
			.catch((err) => console.warn('cannot close the install of a plugin', err));
	}

	const isTooSoon = () => isAsking && performance.now() - askedAt < MINIMUM_LOOK_MS;
	/** A press that does nothing would still take the focus, and then Enter installs the plugin. */
	function keepFocus(event: MouseEvent) {
		if (isLeftOver(event) || isTooSoon()) event.preventDefault();
	}

	async function act() {
		if (isTooSoon()) return;
		if (isAsking) {
			commands
				.pluginInstallConfirm(install.id)
				.catch((err) => console.warn('cannot install the plugin', err));
		} else if (canOpenWindow && plugin?.windowSize) {
			windowFailed = false;
			try {
				await onopenwindow(plugin.moduleId, plugin.windowSize);
				close();
			} catch (err) {
				windowFailed = true;
				console.warn('cannot open the window of the plugin', err);
			}
		}
	}
</script>

<!-- All labels take their room, so the button has one size whichever of them it shows. -->
{#snippet label(texts: string[], shown: string)}
	<span class="grid">
		{#each texts as text (text)}
			<span
				class={['col-start-1 row-start-1', text !== shown && 'invisible']}
				aria-hidden={text !== shown}
			>
				{text}
			</span>
		{/each}
	</span>
{/snippet}

<Modal {title} onClose={close} width="34rem">
	<!-- What Streamline says comes first, so a small window shows it without scrolling. -->
	<!-- It has room for the longest usual question, so nothing moves between the steps. In a window too
	low for that it grows with its text and only the dialog scrolls. -->
	<!-- In the tab order, so the keyboard can scroll a text that is longer than its place. -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
	<div
		role="group"
		aria-label={title}
		tabindex="0"
		class="min-h-80 shrink-0 rounded pr-3 focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none [@media(min-height:50rem)]:h-80 [@media(min-height:50rem)]:overflow-y-auto"
	>
		<div role="status" class="flex flex-col gap-2 text-primary-100 select-text">
			{#if step.kind === 'checking'}
				<p>{m.plugin_install_checking()}</p>
			{:else if step.kind === 'asking' && update}
				{#if onAir}
					<p class="font-semibold text-warning-300">{m.plugin_update_on_air()}</p>
				{/if}
				<p class="text-base font-semibold">{updateQuestions[update.change](versions)}</p>
				{#if otherMaker}
					<p class="wrap-anywhere text-warning-300">{otherMaker}</p>
				{/if}
				{#if update.affected.length > 0}
					<p class="text-warning-300">
						{m.plugin_update_affected({ names: listOfNames(update.affected) })}
					</p>
				{/if}
				{#if update.change === 'older'}
					<p>{m.plugin_go_back_stored(versions)}</p>
				{/if}
				<p>
					{m.plugin_update_restarts()}
					{#if plugin?.windowSize}{m.plugin_update_windows()}{/if}
				</p>
				<p>{m.plugin_install_own_risk()} {m.plugin_install_trust()}</p>
			{:else if step.kind === 'asking'}
				<p class="text-base font-semibold text-warning-300">{m.plugin_install_own_risk()}</p>
				<p>{m.plugin_install_not_checked()}</p>
				<p>{m.plugin_install_access()}</p>
				<p>{m.plugin_install_trust()}</p>
			{:else if step.kind === 'installing'}
				<p>{update ? m.plugin_update_installing(versions) : m.plugin_install_installing()}</p>
			{:else if step.kind === 'installed'}
				<p class="text-base font-semibold">
					{update ? m.plugin_update_done(versions) : m.plugin_install_done()}
				</p>
				{#if isOff}
					<p>{m.plugin_update_still_off()}</p>
				{:else if step.isStarting}
					<p>{m.plugin_install_starting()}</p>
				{:else if step.stopReason}
					<p class="text-warning-300">{stopMessages[step.stopReason]()}</p>
				{:else if plugin?.windowSize}
					<p>{showsWindows ? m.plugin_install_has_window() : m.plugin_update_still_hidden()}</p>
				{:else}
					<p>{m.plugin_install_in_background()}</p>
				{/if}
			{:else}
				<p class="text-base font-semibold">
					{refusals[step.reason](versions)}
				</p>
				{#if step.stopReason}
					<p>{updateStopMessages[step.stopReason]()}</p>
				{/if}
				{#if step.oldFolder}
					{@const { path, problem, reason } = step.oldFolder}
					<p><bdi class="font-mono wrap-anywhere" translate="no">{path}</bdi></p>
					<p class="wrap-anywhere">{oldFolderProblems[problem]({ reason: isolated(reason) })}</p>
				{/if}
				{#if step.detail}
					<p class="text-xs text-primary-300">
						{m.plugin_install_details()}<br />
						<bdi class="font-mono wrap-anywhere" lang="en" translate="no">{step.detail}</bdi>
					</p>
				{/if}
			{/if}
			{#if windowFailed}
				<p class="text-danger-300">{m.plugin_install_window_failed()}</p>
			{/if}
		</div>
	</div>
	<PluginFacts label={m.plugin_install_about()} {facts} />
	{#snippet actions()}
		<div class="contents" data-scrolls-along>
			<button
				bind:this={closeButton}
				type="button"
				class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
				onclick={(event) => isLeftOver(event) || close()}
				{@attach focusInPlace}
			>
				{@render label(
					[m.plugin_install_cancel(), m.plugin_install_close()],
					step.kind === 'checking' || isAsking
						? m.plugin_install_cancel()
						: m.plugin_install_close()
				)}
			</button>
			<button
				bind:this={actionButton}
				type="button"
				class={[
					'rounded border px-3 py-1.5 focus:border-secondary-500 focus:outline-none aria-disabled:opacity-50',
					isDowngrade
						? 'border-danger-500 bg-danger-500 text-white not-aria-disabled:hover:bg-danger-600'
						: 'border-primary-700 bg-primary-800 text-primary-100 not-aria-disabled:hover:bg-primary-700',
					!hasAction && 'invisible'
				]}
				aria-disabled={!isAsking && !canOpenWindow}
				onmousedown={keepFocus}
				onclick={(event) => isLeftOver(event) || act()}
			>
				{@render label(
					[
						m.plugin_install_confirm(),
						...Object.values(updateLabels).map((text) => text()),
						m.plugin_install_open_window()
					],
					isInstalled ? m.plugin_install_open_window() : confirmLabel
				)}
			</button>
		</div>
	{/snippet}
</Modal>
