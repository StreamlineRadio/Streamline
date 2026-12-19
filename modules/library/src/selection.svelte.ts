import { SvelteSet } from 'svelte/reactivity';

/**
 * The songs the user selected in a list, by the id of their entry. The ids are what the host
 * works on, so the selection holds also songs that are not in view, such as after "Select all".
 */
export class Selection {
	#ids = new SvelteSet<number>();
	/** The row a Shift-click range starts at. `null` before a row was clicked. */
	anchor: number | null = null;
	/** Counts the changes, so an answer that was waited for can tell that the selection moved on. */
	version = 0;

	get size(): number {
		return this.#ids.size;
	}

	get ids(): number[] {
		return [...this.#ids];
	}

	has(entryId: number): boolean {
		return this.#ids.has(entryId);
	}

	/**
	 * Takes the next number for a change that waits for an answer. The answer may be used while
	 * `version` is still this number: any change after it, and the next change that waits, make it stale.
	 */
	expectChange(): number {
		return ++this.version;
	}

	/** Selects this row and no other, and starts ranges at it. */
	only(entryId: number, index: number) {
		this.#ids.clear();
		this.#ids.add(entryId);
		this.anchor = index;
		this.version++;
	}

	/** Adds the row to the selection, or takes it out when it is in, and starts ranges at it. */
	toggle(entryId: number, index: number) {
		if (!this.#ids.delete(entryId)) this.#ids.add(entryId);
		this.anchor = index;
		this.version++;
	}

	/** Selects the rows of a range, and with `keepOthers` also what was selected. */
	range(entryIds: number[], keepOthers: boolean) {
		if (!keepOthers) this.#ids.clear();
		for (const entryId of entryIds) this.#ids.add(entryId);
		this.version++;
	}

	selectAll(entryIds: number[]) {
		this.#ids.clear();
		for (const entryId of entryIds) this.#ids.add(entryId);
		this.anchor = 0;
		this.version++;
	}

	clear() {
		this.#ids.clear();
		this.anchor = null;
		this.version++;
	}

	/** The rows moved, so the row the next range starts at is not where it was. */
	forgetAnchor() {
		this.anchor = null;
	}
}
