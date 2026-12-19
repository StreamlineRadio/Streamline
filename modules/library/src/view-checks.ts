/** How long the rows in view hold still before their files are checked, so a scroll asks once. */
export const SETTLE_MS = 300;
/** How long a check that the host had no room for waits before it asks again. */
export const RETRY_MS = 2_000;

const isBusy = (err: unknown) =>
	typeof err === 'object' && err !== null && 'kind' in err && err.kind === 'busy';

/**
 * Checks the files of the songs in view once the rows hold still, and again whenever other songs
 * come into view. A check that the host has no room for asks again a while later, for the songs in
 * view by then.
 */
export class ViewChecks {
	#check: (songIds: string[]) => Promise<unknown>;
	#songIds: string[] = [];
	#timer: ReturnType<typeof setTimeout> | undefined;

	constructor(check: (songIds: string[]) => Promise<unknown>) {
		this.#check = check;
	}

	show(songIds: string[]) {
		const isSame =
			songIds.length === this.#songIds.length &&
			songIds.every((songId, index) => songId === this.#songIds[index]);
		if (isSame) return;
		this.#songIds = songIds;
		this.#waitFor(SETTLE_MS);
	}

	stop() {
		clearTimeout(this.#timer);
		this.#timer = undefined;
	}

	#waitFor(delay: number) {
		clearTimeout(this.#timer);
		this.#timer = setTimeout(() => void this.#send(), delay);
	}

	async #send() {
		this.#timer = undefined;
		if (this.#songIds.length === 0) return;
		try {
			await this.#check(this.#songIds);
		} catch (err) {
			if (!isBusy(err)) {
				console.warn('cannot check the files of the songs in view', err);
			} else if (this.#timer === undefined) {
				this.#waitFor(RETRY_MS);
			}
		}
	}
}
