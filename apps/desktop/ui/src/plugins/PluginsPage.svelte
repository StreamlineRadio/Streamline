<script lang="ts">
	import { commands, type ListedModule_Serialize as ListedModule } from '../lib/bindings';
	import { inLanguageOfApp } from '../lib/in-language';
	import { windowTitle } from '../modules/window-title';
	import { m } from '../paraglide/messages.js';
	import type { PluginList } from './plugin-list.svelte';
	import PluginRow from './PluginRow.svelte';
	import PluginTrust from './PluginTrust.svelte';

	/**
	 * Every module there is, with how it does and what the user can do with it, and the files in the
	 * plugin folder that are not installed. It fills the place it gets, and scrolls in it.
	 */
	let {
		list,
		modules,
		appVersion,
		hasWindowOf,
		hasSettings,
		onopensettings,
		onremove
	}: {
		list: PluginList;
		modules: Record<string, ListedModule>;
		appVersion: string;
		/** Whether a module has a window in the layout, which can be away now. */
		hasWindowOf: (moduleId: string) => boolean;
		/** Whether a module has settings, and no window with a button for them. */
		hasSettings: (moduleId: string) => boolean;
		onopensettings: (moduleId: string) => void;
		onremove: (moduleId: string) => void;
	} = $props();

	const pageId = $props.id();
	const rows = $derived(
		Object.entries(modules)
			.map(([moduleId, listed]) => {
				const ownName = listed.name && inLanguageOfApp(listed.name);
				return { moduleId, listed, name: ownName || windowTitle({ moduleId, title: '' }) };
			})
			.sort((first, second) => first.name.localeCompare(second.name))
	);
	const builtIns = $derived(rows.filter(({ listed }) => listed.builtIn));
	const plugins = $derived(rows.filter(({ listed }) => !listed.builtIn));

	/** Changes when a plugin is installed, updated or removed. */
	const packages = $derived(
		Object.values(modules)
			.map(({ sha256 }) => sha256)
			.join()
	);

	$effect(() => list.settle(modules));
	$effect(() => {
		void packages;
		void list.lookForFiles();
	});

	const warn = (what: string) => (err: unknown) => console.warn(what, err);
	const pickPlugin = () => commands.pluginInstallPick().catch(warn('cannot let the user pick'));
	const openFolder = () => commands.pluginFolderOpen().catch(warn('cannot open the plugin folder'));
	const installFile = (file: string) =>
		commands.pluginFolderInstall(file).catch(warn('cannot install a file of the folder'));

	/** Back to where the user was, before the dialog made room for another one. */
	function goBack(page: HTMLElement) {
		page.scrollTop = list.place.scrollTop;
		const places = [...page.querySelectorAll<HTMLElement>('[data-control]')];
		const place = places.find(({ dataset }) => dataset.control === list.place.control);
		const control = place?.matches('button') ? place : place?.querySelector('button, input');
		if (control instanceof HTMLElement) control.focus();
		else list.place.control = undefined;
	}

	function rememberControl({ target }: Event) {
		const place = target instanceof Element && target.closest<HTMLElement>('[data-control]');
		list.place.control = place ? place.dataset.control : undefined;
	}
</script>

<!-- The user comes back from the file manager, maybe with a new file in the folder. -->
<svelte:window onfocus={() => list.lookForFiles()} />

{#snippet button(label: string, control: string, onclick: () => void, name?: string)}
	<button
		type="button"
		class="shrink-0 rounded border border-primary-700 bg-primary-800 px-2 py-1 text-xs text-primary-100 hover:bg-primary-700 focus:border-secondary-500 focus:outline-none"
		aria-label={name}
		data-control={control}
		{onclick}
	>
		{label}
	</button>
{/snippet}

{#snippet moduleRows(shown: typeof rows)}
	<ul class="flex flex-col gap-2">
		{#each shown as { moduleId, name, listed } (moduleId)}
			<PluginRow
				{moduleId}
				{name}
				{listed}
				{list}
				version={listed.builtIn ? appVersion : listed.version}
				isInLayout={hasWindowOf(moduleId)}
				onopensettings={hasSettings(moduleId) ? () => onopensettings(moduleId) : undefined}
				onremove={listed.builtIn ? undefined : () => onremove(moduleId)}
			/>
		{/each}
	</ul>
{/snippet}

<div
	class="flex h-full flex-col gap-5 overflow-y-auto pr-3 *:shrink-0"
	role="presentation"
	onscroll={({ currentTarget }) => (list.place.scrollTop = currentTarget.scrollTop)}
	onfocusin={rememberControl}
	onclickcapture={rememberControl}
	{@attach goBack}
>
	<section aria-labelledby="{pageId}-built-in" class="flex flex-col gap-2">
		<h2 id="{pageId}-built-in" class="text-xs font-semibold text-primary-300">
			{m.plugins_built_in()}
		</h2>
		{@render moduleRows(builtIns)}
	</section>
	<section aria-labelledby="{pageId}-installed" class="flex flex-col gap-2">
		<div class="flex flex-wrap items-center gap-2">
			<h2 id="{pageId}-installed" class="mr-auto text-xs font-semibold text-primary-300">
				{m.plugins_installed()}
			</h2>
			{@render button(m.plugins_open_folder(), 'folder', openFolder)}
			{@render button(m.plugin_install_menu(), 'install', pickPlugin)}
		</div>
		<PluginTrust />
		{#if plugins.length > 0}
			{@render moduleRows(plugins)}
		{:else}
			<p class="text-sm text-primary-300">{m.plugins_none()}</p>
		{/if}
	</section>
	<!-- Last, because it is only here once the folder is read. -->
	{#if list.files.length > 0}
		<section aria-labelledby="{pageId}-files" class="flex flex-col gap-2">
			<h2 id="{pageId}-files" class="text-xs font-semibold text-primary-300">
				{m.plugins_in_folder()}
			</h2>
			<ul class="flex flex-col gap-2">
				{#each list.files as file (file)}
					<li
						class="flex items-center gap-3 rounded border border-primary-700 bg-primary-900 px-3 py-2 text-sm text-primary-100"
					>
						<span class="min-w-0 flex-1 truncate select-text" title={file} translate="no">
							<bdi>{file}</bdi>
						</span>
						{@render button(
							m.plugin_folder_install(),
							`file ${file}`,
							() => installFile(file),
							m.plugins_install_file({ file })
						)}
					</li>
				{/each}
			</ul>
		</section>
	{/if}
</div>
