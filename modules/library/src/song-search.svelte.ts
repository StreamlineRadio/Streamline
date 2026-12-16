import type { SongPage } from './types';

/**
 * The songs that match the search box. It asks for one search at a time: text that changes
 * meanwhile is searched for once the running search is done, so typing never piles up searches and
 * an old answer never replaces a newer one.
 */
export class SongSearch {
	text = $state('');
	/** `undefined` until the first answer. */
	page = $state.raw<SongPage | undefined>(undefined);
	failed = $state(false);
	#search: (text: string) => Promise<SongPage>;
	#running = false;
	#stale = false;

	constructor(search: (text: string) => Promise<SongPage>) {
		this.#search = search;
	}

	async refresh() {
		this.#stale = true;
		if (this.#running) return;
		this.#running = true;
		while (this.#stale) {
			this.#stale = false;
			try {
				const page = await this.#search(this.text);
				if (this.#stale) continue;
				this.page = page;
				this.failed = false;
			} catch (err) {
				console.warn('the library search failed', err);
				this.failed = true;
			}
		}
		this.#running = false;
	}
}
