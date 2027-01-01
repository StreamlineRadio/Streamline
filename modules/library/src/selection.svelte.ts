import { SvelteSet } from 'svelte/reactivity';

/**
 * The songs the user selected in a list, by the id of their entry. The ids are what the host
 * works on, so the selection holds also songs that are not in view, such as after "Select all".
 */
export class Selection {
	#ids = new SvelteSet<number>();
	/** The entry of the song a Shift-click range starts at, so it stays that song when the list changes. `null` before a song was clicked. */
	anchor: number | null = null;
	/** Counts the changes, so an answer that was waited for can tell that the selection moved on. */
	version = 0;

	get size(): number {
		return this.#ids.size;
	}

	get ids(): number[] {
		// Not `[...this.#ids]`: after about a thousand times WebKitGTK 2.52 takes the entries out of
		// the set without its iterator, and then the reader no longer follows the set.
		return Array.from(this.#ids);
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

	/** Selects this song and no other, and starts ranges at it. */
	only(entryId: number) {
		this.#ids.clear();
		this.#ids.add(entryId);
		this.anchor = entryId;
		this.version++;
	}

	/** Adds the song to the selection, or takes it out when it is in, and starts ranges at it. */
	toggle(entryId: number) {
		if (!this.#ids.delete(entryId)) this.#ids.add(entryId);
		this.anchor = entryId;
		this.version++;
	}

	/** Selects the rows of a range, and with `keepOthers` also what was selected. Later ranges start at `anchor` when it is given. */
	range(entryIds: number[], keepOthers: boolean, anchor?: number) {
		if (!keepOthers) this.#ids.clear();
		for (const entryId of entryIds) this.#ids.add(entryId);
		if (anchor !== undefined) this.anchor = anchor;
		this.version++;
	}

	/** Takes these songs out of the selection, as far as they are in it. */
	drop(entryIds: number[]) {
		let hasDropped = false;
		for (const entryId of entryIds) hasDropped = this.#ids.delete(entryId) || hasDropped;
		if (hasDropped) this.version++;
	}

	selectAll(entryIds: number[]) {
		this.#ids.clear();
		for (const entryId of entryIds) this.#ids.add(entryId);
		this.anchor = entryIds[0] ?? null;
		this.version++;
	}

	clear() {
		this.#ids.clear();
		this.anchor = null;
		this.version++;
	}
}
