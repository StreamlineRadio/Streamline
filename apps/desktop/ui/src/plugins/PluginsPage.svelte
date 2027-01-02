<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { commands, type ListedModule_Serialize as ListedModule } from '../lib/bindings';
	import { inLanguageOfApp } from '../lib/in-language';
	import { windowTitle } from '../modules/window-title';
	import { m } from '../paraglide/messages.js';
	import type { PluginList } from './plugin-list.svelte';
	import PluginRow from './PluginRow.svelte';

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

	/** How long the store can take to have a plugin whose file is not among the others any more. */
	const ROW_COMES_WITHIN_MS = 1000;

	const pageId = $props.id();
	let scroller = $state<HTMLElement>();
	let content = $state<HTMLElement>();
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

	let releaseTimer: ReturnType<typeof setTimeout> | undefined;
	let placesKept = 0;

	$effect(() => list.settle(modules));
	$effect(() => () => clearTimeout(releaseTimer));
	$effect.pre(() => {
		void packages;
		void untrack(() => keepPlace());
	});

	/**
	 * Reads the files of the folder, and leaves the list where the user has it. WebKitGTK moves a list
	 * when a row moves in it, or when it is shorter for a moment, as it is after a removal until the
	 * file of the plugin is read. Of more at the same time only the last one gives the height free.
	 */
	async function keepPlace(releaseAfterMs = 0) {
		const turn = ++placesKept;
		clearTimeout(releaseTimer);
		const place = scroller?.scrollTop ?? 0;
		if (content) content.style.minHeight = `${content.offsetHeight}px`;
		const filesAreRead = list.lookForFiles();
		await tick();
		if (scroller) scroller.scrollTop = place;
		// This can take as long as an install, and the user can scroll by then.
		await filesAreRead;
		if (turn === placesKept) releaseTimer = setTimeout(releaseHeight, releaseAfterMs);
	}

	function releaseHeight() {
		if (content) content.style.minHeight = '';
	}

	const warn = (what: string) => (err: unknown) => console.warn(what, err);
	const pickPlugin = () => commands.pluginInstallPick().catch(warn('cannot let the user pick'));
	const openFolder = () => commands.pluginFolderOpen().catch(warn('cannot open the plugin folder'));
	const openFolderOf = (moduleId: string) =>
		commands.pluginOwnFolderOpen(moduleId).catch(warn('cannot open the folder of a plugin'));
	const installFile = (file: string) =>
		commands.pluginFolderInstall(file).catch(warn('cannot install a file of the folder'));

	/**
	 * WebKit on macOS leaves the focus where it was on a click, and a dialog that comes from a control
	 * gives the focus back to what had it.
	 */
	function focusClicked({ target }: Event) {
		if (target instanceof Element) {
			target.closest<HTMLElement>('button, input')?.focus({ preventScroll: true });
		}
	}
</script>

<!-- The user comes back from the file manager, maybe with a new file in the folder. Or a plugin was just
installed: then its file can be gone before its row is there. -->
<svelte:window onfocus={() => keepPlace(ROW_COMES_WITHIN_MS)} />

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
				onopenfolder={listed.builtIn ? undefined : () => openFolderOf(moduleId)}
				onremove={listed.builtIn ? undefined : () => onremove(moduleId)}
			/>
		{/each}
	</ul>
{/snippet}

<div
	bind:this={scroller}
	class="h-full overflow-y-auto pr-3"
	role="presentation"
	onclickcapture={focusClicked}
>
	<div bind:this={content} class="flex flex-col gap-5">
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
</div>
