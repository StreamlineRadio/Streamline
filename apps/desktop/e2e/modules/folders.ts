/**
 * The web UI of a module that shows the folders of the library with their songs, and changes them,
 * for `plugin-folders.e2e.ts`.
 */

import type { HostApi, LibraryFolder } from '@streamline/components/host-api';

const LIBRARY = 'streamline:library@1';

export function mount(element: HTMLElement, hostApi: HostApi): void {
	const list = element.appendChild(document.createElement('pre'));
	let folders: LibraryFolder[] = [];
	const titles = new Map<string, string[]>();

	/** A line per folder, such as `  Intro: one, two` for one in another folder. */
	const linesOf = (level: LibraryFolder[], indent: string): string[] =>
		level.flatMap(({ id, name, children }) => [
			`${indent}${name}: ${(titles.get(id) ?? []).join(', ')}`,
			...linesOf(children, `${indent}  `)
		]);
	const idsOf = (level: LibraryFolder[]): string[] =>
		level.flatMap(({ id, children }) => [id, ...idsOf(children)]);
	const show = () => (list.textContent = linesOf(folders, '').join('\n'));

	async function read(folderId: string) {
		const found: string[] = [];
		for (;;) {
			const query = { folderId, offset: found.length };
			// A folder that is gone by now is out of the state as well.
			const page = await hostApi.rpc('library', LIBRARY, 'readList', { query }).catch(() => null);
			if (!page?.entries.length) break;
			found.push(...page.entries.map(({ song }) => song.title));
		}
		titles.set(folderId, found);
		show();
	}

	hostApi.state.subscribe([LIBRARY], (message) => {
		if (message.kind === 'snapshot') {
			folders = message.entries[0]?.state.folders ?? [];
			idsOf(folders).forEach(read);
		} else if (message.kind === 'patch' && message.changes.folders) {
			folders = message.changes.folders;
			show();
		} else if (message.kind === 'event' && message.event === 'listsChanged') {
			(message.payload.folderIds ?? idsOf(folders)).forEach(read);
		}
	});

	const answers: Record<number, unknown> = {};
	window.addEventListener('message', async ({ data }) => {
		if (!data?.command) return;
		answers[data.id] = await hostApi
			.rpc('library', LIBRARY, data.command, data.payload)
			.catch((err) => ({ refused: err.reason ?? err.kind }));
	});
	setInterval(() => parent.postMessage({ shown: { list: list.textContent, answers } }, '*'), 50);
}
