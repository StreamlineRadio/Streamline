import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import LibraryWindow from './LibraryWindow.svelte';

const { commands, channels } = vi.hoisted(() => ({
	commands: {
		storeSubscribe: vi.fn(),
		storeAck: vi.fn(),
		pickFolders: vi.fn(),
		libraryAddFolder: vi.fn(),
		libraryRemoveFolder: vi.fn(),
		libraryScanFolder: vi.fn(),
		librarySearch: vi.fn(),
		deckLoad: vi.fn()
	},
	channels: [] as Array<{ onmessage: (payload: unknown) => void }>
}));

vi.mock('../lib/bindings', () => ({ commands }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
		constructor() {
			channels.push(this);
		}
	}
}));

const LIBRARY = 'streamline:library@1';
const SCAN = 'streamline:library-scan@1';

const song = {
	id: 'a1',
	title: 'So What',
	artist: 'Miles Davis',
	album: null,
	durationSec: 545,
	path: '/music/so-what.flac'
};

let seq = 0;

async function connectedStore() {
	const store = new HostStore();
	await store.connect();
	seq = 0;
	hostSends({
		kind: 'snapshot',
		entries: [
			{ instance: 'host', interface: LIBRARY, state: { folders: ['/music'], revision: 0 } },
			{
				instance: '/music',
				interface: SCAN,
				state: { scanning: true, total: 40, scanned: 10 }
			}
		]
	});
	return store;
}

function hostSends(message: Record<string, unknown>) {
	channels.at(-2)?.onmessage([{ epoch: 1, seq: ++seq, ...message } as StoreMessage]);
}

describe('LibraryWindow', () => {
	beforeEach(() => {
		channels.length = 0;
		for (const command of Object.values(commands)) {
			command.mockReset();
			command.mockResolvedValue(null);
		}
		commands.librarySearch.mockResolvedValue({ songs: [song], total: 1 });
	});

	it('shows the folders of the host and how far their scans are', async () => {
		render(LibraryWindow, { store: await connectedStore() });
		expect(screen.getByText('Scanning 10 of 40')).toBeInTheDocument();

		channels
			.at(-1)
			?.onmessage([{ instance: '/music', interface: SCAN, field: 'scanned', value: 25 }]);
		await tick();
		expect(screen.getByText('Scanning 25 of 40')).toBeInTheDocument();

		hostSends({
			kind: 'patch',
			instance: '/music',
			interface: SCAN,
			changes: { scanning: false }
		});
		await tick();
		expect(screen.queryByRole('progressbar')).not.toBeInTheDocument();
	});

	it('searches again when the host says the songs changed, and not for every store message', async () => {
		render(LibraryWindow, { store: await connectedStore() });
		await screen.findByRole('button', { name: /So What/ });

		channels
			.at(-1)
			?.onmessage([{ instance: '/music', interface: SCAN, field: 'scanned', value: 25 }]);
		await tick();
		expect(commands.librarySearch).toHaveBeenCalledExactlyOnceWith('');

		hostSends({ kind: 'patch', instance: 'host', interface: LIBRARY, changes: { revision: 1 } });
		await tick();
		expect(commands.librarySearch).toHaveBeenCalledTimes(2);
	});

	it('loads a double-clicked song into the deck', async () => {
		render(LibraryWindow, { store: await connectedStore() });

		await fireEvent.dblClick(await screen.findByRole('button', { name: /So What/ }));

		expect(commands.deckLoad).toHaveBeenCalledExactlyOnceWith('a1');
	});

	it('says in the library that a playing deck does not load the song', async () => {
		commands.deckLoad.mockRejectedValue({ kind: 'playing' });
		render(LibraryWindow, { store: await connectedStore() });

		await fireEvent.dblClick(await screen.findByRole('button', { name: /So What/ }));

		expect(await screen.findByRole('alert')).toHaveTextContent(/The deck is playing/);
	});

	it('adds the picked folders and scans and removes one through the host commands', async () => {
		commands.pickFolders.mockResolvedValue(['/jingles']);
		const store = await connectedStore();
		hostSends({ kind: 'removed', instance: '/music', interface: SCAN });
		render(LibraryWindow, { store });

		await fireEvent.click(screen.getByRole('button', { name: 'Add a folder' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Scan again' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Remove' }));
		await fireEvent.click(screen.getAllByRole('button', { name: 'Remove' })[1]);

		expect(commands.pickFolders).toHaveBeenCalledExactlyOnceWith(true);
		await vi.waitFor(() =>
			expect(commands.libraryAddFolder).toHaveBeenCalledExactlyOnceWith('/jingles')
		);
		expect(commands.libraryScanFolder).toHaveBeenCalledExactlyOnceWith('/music');
		expect(commands.libraryRemoveFolder).toHaveBeenCalledExactlyOnceWith('/music');
	});
});
