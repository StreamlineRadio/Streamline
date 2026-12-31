<script lang="ts">
	import { Modal } from '@streamline/components';
	import {
		commands,
		type InstallRefusal,
		type OpenInstall_Serialize as OpenInstall,
		type StopReason,
		type WindowSize
	} from '../lib/bindings';
	import { inLanguageOfApp } from '../lib/in-language';
	import { m } from '../paraglide/messages.js';

	/**
	 * The window that installs a plugin, from the first look at the file to how it went. It has the
	 * same size and the same places for everything in each step, whatever the plugin is.
	 */
	let {
		install,
		showsWindows,
		onopenwindow
	}: {
		install: OpenInstall;
		/** False for a plugin that is off or hidden, which a window of it would be too. */
		showsWindows: boolean;
		/** Opens the window of the plugin, or brings the one it has to the front. */
		onopenwindow: (moduleId: string, size: WindowSize) => Promise<void>;
	} = $props();

	const refusals: Record<InstallRefusal, (values: { version: string }) => string> = {
		unreadable: m.plugin_install_refused_unreadable,
		notAPlugin: m.plugin_install_refused_not_a_plugin,
		tooLarge: m.plugin_install_refused_too_large,
		forbiddenFile: m.plugin_install_refused_forbidden_file,
		otherStreamline: m.plugin_install_refused_other_streamline,
		mistake: m.plugin_install_refused_mistake,
		reservedId: m.plugin_install_refused_reserved_id,
		alreadyInstalled: m.plugin_install_refused_already_installed,
		otherVersion: m.plugin_install_refused_other_version,
		notSaved: m.plugin_install_refused_not_saved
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
	/** Shorter than this nobody reads a question. */
	const MINIMUM_LOOK_MS = 500;

	const plugin = $derived(install.plugin);
	const step = $derived(install.step);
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
		closeButton?.focus();
	});

	$effect(() => {
		if (!hasAction && document.activeElement === actionButton) closeButton?.focus();
	});

	function close() {
		commands
			.pluginInstallClose(install.id)
			.catch((err) => console.warn('cannot close the install of a plugin', err));
	}

	// With several files the next one is in the same place at once, so what is left of a press on the
	// window before it lands on this one: the second click of a double-click, or a key that is held.
	const isLeftOver = (event: MouseEvent) => event.detail > 1;
	const isTooSoon = () => isAsking && performance.now() - askedAt < MINIMUM_LOOK_MS;
	function dropHeldKey(event: KeyboardEvent) {
		if (event.repeat && event.key === 'Enter') event.preventDefault();
	}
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

	const focusOnShow = (button: HTMLButtonElement) => button.focus();
</script>

<!-- Both labels take their room, so the button has one size whichever of them it shows. -->
{#snippet label(first: string, second: string, showsSecond: boolean)}
	<span class="grid">
		<span class={['col-start-1 row-start-1', showsSecond && 'invisible']} aria-hidden={showsSecond}>
			{first}
		</span>
		<span
			class={['col-start-1 row-start-1', !showsSecond && 'invisible']}
			aria-hidden={!showsSecond}
		>
			{second}
		</span>
	</span>
{/snippet}

<Modal title={m.plugin_install_title()} onClose={close} width="34rem">
	<!-- What Streamline says comes first, so a small window shows it without scrolling. -->
	<!-- In the tab order, so the keyboard can scroll a text that is longer than its place. -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
	<div
		role="group"
		aria-label={m.plugin_install_title()}
		tabindex="0"
		class="h-60 shrink-0 overflow-y-auto rounded focus-visible:ring-2 focus-visible:ring-secondary-300 focus-visible:outline-none"
	>
		<div role="status" class="flex flex-col gap-3 text-primary-100 select-text">
			{#if step.kind === 'checking'}
				<p>{m.plugin_install_checking()}</p>
			{:else if step.kind === 'asking'}
				<p class="text-base font-semibold text-warning-300">{m.plugin_install_own_risk()}</p>
				<p>{m.plugin_install_not_checked()}</p>
				<p>{m.plugin_install_access()}</p>
				<p>{m.plugin_install_trust()}</p>
			{:else if step.kind === 'installing'}
				<p>{m.plugin_install_installing()}</p>
			{:else if step.kind === 'installed'}
				<p class="text-base font-semibold">{m.plugin_install_done()}</p>
				{#if step.isStarting}
					<p>{m.plugin_install_starting()}</p>
				{:else if step.stopReason}
					<p class="text-warning-300">{stopMessages[step.stopReason]()}</p>
				{:else if plugin?.windowSize}
					<p>{m.plugin_install_has_window()}</p>
				{:else}
					<p>{m.plugin_install_in_background()}</p>
				{/if}
			{:else}
				<p class="text-base font-semibold">
					{refusals[step.reason]({ version: step.installedVersion ?? '' })}
				</p>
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
	<section
		aria-label={m.plugin_install_about()}
		class="shrink-0 rounded border border-primary-700 bg-primary-900 p-3"
	>
		<h2 class="mb-2 text-xs text-primary-300">{m.plugin_install_about()}</h2>
		<dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 select-text">
			{#each facts as { label: factLabel, value } (factLabel)}
				<dt class="text-primary-300">{factLabel}</dt>
				<dd class="h-5 truncate text-primary-100" title={value} translate="no">
					<bdi>{value ?? ''}</bdi>
				</dd>
			{/each}
		</dl>
	</section>
	{#snippet actions()}
		<div class="contents" data-scrolls-along>
			<button
				bind:this={closeButton}
				type="button"
				class="rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
				onclick={(event) => isLeftOver(event) || close()}
				onkeydown={dropHeldKey}
				{@attach focusOnShow}
			>
				{@render label(
					m.plugin_install_cancel(),
					m.plugin_install_close(),
					step.kind !== 'checking' && !isAsking
				)}
			</button>
			<button
				bind:this={actionButton}
				type="button"
				class={[
					'rounded border border-primary-700 bg-primary-800 px-3 py-1.5 text-primary-100 not-aria-disabled:hover:bg-primary-700 focus:border-secondary-500 focus:outline-none aria-disabled:opacity-50',
					!hasAction && 'invisible'
				]}
				aria-disabled={!isAsking && !canOpenWindow}
				onmousedown={keepFocus}
				onclick={(event) => isLeftOver(event) || act()}
				onkeydown={dropHeldKey}
			>
				{@render label(m.plugin_install_confirm(), m.plugin_install_open_window(), isInstalled)}
			</button>
		</div>
	{/snippet}
</Modal>
