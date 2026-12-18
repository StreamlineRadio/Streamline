import type { ImportProgress } from './types';

/** An add that is gone, with what it said last. */
export interface FinishedImport {
	/** `null` when it went before its files were counted. */
	total: number | null;
	alreadyThere: number;
}

/**
 * Tells when an add is over. The host keeps an add in the store while it runs and takes it out
 * when it is done, so an add that is gone and was not stopped is finished. The store is told of
 * every change, but a window that reads it only sees the state after a few changes at once, so
 * this has to be told of each one.
 */
export class ImportTracker {
	#seen = new Map<number, ImportProgress>();
	#stopped = new Set<number>();
	#onFinished: (finished: FinishedImport) => void;

	constructor(onFinished: (finished: FinishedImport) => void) {
		this.#onFinished = onFinished;
	}

	/** The user clicked "Stop" on the add, so it is not finished when it goes. */
	stopped(importId: number) {
		this.#stopped.add(importId);
	}

	/** The host refused to stop the add, so it is finished when it goes after all. */
	notStopped(importId: number) {
		this.#stopped.delete(importId);
	}

	/** The adds as the host has them now. */
	update(imports: ImportProgress[]) {
		const now = new Map(imports.map((progress) => [progress.id, progress]));
		for (const [importId, last] of this.#seen) {
			if (now.has(importId)) continue;
			if (this.#stopped.delete(importId)) continue;
			this.#onFinished({ total: last.total, alreadyThere: last.alreadyThere });
		}
		this.#seen = now;
	}
}
