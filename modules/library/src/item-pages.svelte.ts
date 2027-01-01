import type { ItemPage, LibraryItem } from './types';

/** How many items the host answers with at most, `PAGE_SIZE` in the Rust crate. */
export const PAGE_SIZE = 200;

/** Pages kept, so scrolling back and forth over a few pages asks for nothing. */
const KEPT_PAGES = 5;

/**
 * The rows of one list, in pages. It asks for the pages that hold the rows in view, one request at
 * a time and the first row first, and forgets the ones far from the rows. Text that changes while
 * a page is asked for is searched once the running request is done, so typing never piles up
 * requests and an old answer never replaces a newer one.
 */
export class ItemPages {
	/** `undefined` until the first answer, and again when the Library forgets the count. */
	total = $state<number | undefined>(undefined);
	/** The last request failed. The next `show` asks again. */
	failed = $state(false);
	/** Counts the answers that were taken in, each of which may change the rows. */
	answers = $state(0);
	#pages = $state.raw<{ page: number; items: LibraryItem[] }[]>([]);
	#fetchPage: (text: string, offset: number) => Promise<ItemPage>;
	#text = '';
	/** The pages that hold the rows in view, first to last. */
	#wanted: number[] = [];
	/** The pages answered since the text or the library last changed. */
	#fresh: number[] = [];
	/** The next answer replaces every page, because the text changed. */
	#replaceAll = false;
	#generation = 0;
	#running = false;
	/** Waiting for the requests that run to end. */
	#whenDone: (() => void)[] = [];

	constructor(fetchPage: (text: string, offset: number) => Promise<ItemPage>) {
		this.#fetchPage = fetchPage;
	}

	itemAt(index: number): LibraryItem | undefined {
		const page = Math.floor(index / PAGE_SIZE);
		return this.#pages.find((kept) => kept.page === page)?.items[index % PAGE_SIZE];
	}

	/** The row of the entry, as far as the pages that are there know it. */
	indexOf(entryId: number): number | undefined {
		for (const { page, items } of this.#pages) {
			const found = items.findIndex((item) => item.entryId === entryId);
			if (found !== -1) return page * PAGE_SIZE + found;
		}
		return undefined;
	}

	/** Resolves when the requests for the pages in view are done, also when one of them failed. At once when none run. */
	settled(): Promise<void> {
		return this.#running
			? new Promise((resolve) => this.#whenDone.push(resolve))
			: Promise.resolve();
	}

	/** The rows from `first` to `last`, as far as the list goes, are in view. */
	show(first: number, last: number) {
		const firstPage = Math.floor(first / PAGE_SIZE);
		const lastPage = Math.floor(last / PAGE_SIZE);
		this.#wanted = Array.from(
			{ length: lastPage - firstPage + 1 },
			(_, index) => firstPage + index
		);
		void this.#run();
	}

	/** Lists the items that match `text`, from the top. */
	search(text: string) {
		if (text === this.#text) return;
		this.#text = text;
		this.#replaceAll = true;
		this.#wanted = [0];
		this.#changed();
	}

	/**
	 * Another list shows, such as another folder, or only a part of it: lists it from the top. Its
	 * items are not those of the list before, so none of those show meanwhile. The count stays until
	 * the answer, so the list keeps its size.
	 */
	reopen() {
		this.#pages = [];
		this.#replaceAll = true;
		this.#wanted = [0];
		this.#changed();
	}

	/** The library changed: asks again for the pages in view, and shows the old ones until then. */
	refresh() {
		this.#pages = this.#pages.filter(({ page }) => this.#wanted.includes(page));
		this.#changed();
	}

	#changed() {
		this.#generation++;
		this.#fresh = [];
		void this.#run();
	}

	async #run() {
		if (this.#running) return;
		this.#running = true;
		try {
			for (let page = this.#nextPage(); page !== undefined; page = this.#nextPage()) {
				const generation = this.#generation;
				let answer: ItemPage;
				try {
					answer = await this.#fetchPage(this.#text, page * PAGE_SIZE);
				} catch (err) {
					console.warn('the library could not list its items', err);
					if (generation !== this.#generation) continue;
					this.failed = true;
					return;
				}
				if (generation !== this.#generation) continue;
				this.failed = false;
				this.#accept(page, answer);
			}
		} finally {
			this.#running = false;
			for (const resolve of this.#whenDone.splice(0)) resolve();
		}
	}

	#nextPage(): number | undefined {
		return this.#wanted.find((page) => !this.#fresh.includes(page));
	}

	#accept(page: number, answer: ItemPage) {
		const others = this.#replaceAll ? [] : this.#pages.filter((kept) => kept.page !== page);
		this.#replaceAll = false;
		this.total = answer.total;
		this.answers++;
		this.#fresh.push(page);
		const nearest = this.#wanted[0] ?? page;
		this.#pages = [...others, { page, items: answer.items }]
			.sort((a, b) => Math.abs(a.page - nearest) - Math.abs(b.page - nearest))
			.slice(0, KEPT_PAGES);
	}
}
