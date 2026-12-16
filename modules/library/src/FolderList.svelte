<script lang="ts">
	import { faRotateRight, faTrashCan } from '@fortawesome/free-solid-svg-icons';
	import { IconButton, Modal } from '@streamline/components';
	import { m } from './paraglide/messages.js';
	import { getLocale } from './paraglide/runtime.js';
	import type { Folder, Scan } from './types';

	interface Props {
		folders: Folder[];
		onscan: (path: string) => void;
		/** The user confirmed it. */
		onremove: (path: string) => void;
	}

	const { folders, onscan, onremove }: Props = $props();

	let removing = $state<string | null>(null);

	const numbers = new Intl.NumberFormat(getLocale());

	/** The last part of the path, on Windows too. The root of a drive has none. */
	const nameOf = (path: string) => path.split(/[/\\]/).filter(Boolean).at(-1) ?? path;

	const partDone = (scan: Scan) => (scan.total ? Math.min(1, scan.scanned / scan.total) : 0);

	function confirmRemoval(path: string) {
		removing = null;
		onremove(path);
	}

	const modalButton =
		'rounded border px-4 py-1.5 text-xs font-bold tracking-[0.18em] uppercase transition-colors';
</script>

<ul aria-label={m.library_folders()} class="flex flex-col gap-0.5">
	{#each folders as { path, scan } (path)}
		<li class="flex items-center gap-1 rounded bg-primary-900 py-0.5 pr-0.5 pl-2" title={path}>
			<div class="flex min-w-0 flex-1 flex-col gap-1">
				<div class="flex min-w-0 items-baseline gap-2">
					<span class="max-w-[60%] shrink-0 truncate text-xs font-medium">{nameOf(path)}</span>
					{#if scan}
						<span class="min-w-0 truncate text-xs text-primary-200 tabular-nums">
							{scan.total === null
								? m.library_scan_counting()
								: m.library_scan_progress({
										scanned: numbers.format(scan.scanned),
										total: numbers.format(scan.total)
									})}
						</span>
					{:else}
						<span class="min-w-0 truncate text-xs text-primary-400">{path}</span>
					{/if}
				</div>
				{#if scan}
					<div
						role="progressbar"
						aria-label={nameOf(path)}
						aria-valuemin={0}
						aria-valuemax={scan.total ?? undefined}
						aria-valuenow={scan.total === null ? undefined : scan.scanned}
						class="h-0.5 overflow-hidden rounded bg-primary-700"
					>
						<div
							class="h-full w-full origin-left bg-secondary-500"
							style:transform="scaleX({partDone(scan)})"
						></div>
					</div>
				{/if}
			</div>
			<IconButton
				icon={faRotateRight}
				title={m.library_scan_again()}
				size="xs"
				disabled={scan !== null}
				onclick={() => onscan(path)}
			/>
			<IconButton
				icon={faTrashCan}
				title={m.library_remove()}
				size="xs"
				destructive
				onclick={() => (removing = path)}
			/>
		</li>
	{/each}
</ul>

{#if removing !== null}
	{@const path = removing}
	<Modal title={m.library_remove_title({ name: nameOf(path) })} onClose={() => (removing = null)}>
		<p class="wrap-anywhere text-primary-200">{m.library_remove_message({ path })}</p>
		{#snippet actions()}
			<button
				type="button"
				onclick={() => (removing = null)}
				class={[
					modalButton,
					'border-primary-700 bg-primary-800 text-primary-100 hover:border-primary-600 hover:bg-primary-700'
				]}
			>
				{m.library_cancel()}
			</button>
			<button
				type="button"
				onclick={() => confirmRemoval(path)}
				class={[modalButton, 'border-danger-500 bg-danger-700 text-primary-50 hover:bg-danger-600']}
			>
				{m.library_remove()}
			</button>
		{/snippet}
	</Modal>
{/if}
