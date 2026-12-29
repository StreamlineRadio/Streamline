import { elementUnderToasts } from '@streamline/components/internal';
import { songDragLabel } from './song-drag-label.svelte';

/** Where the pointer is in the window of the app, in CSS pixels, and what is held with it. */
export interface DragPoint {
	x: number;
	y: number;
	shift: boolean;
	/** Ctrl, or Option on a Mac: the songs are added where they land, and stay where they were too. */
	copy: boolean;
}

/** Where songs are over a window. */
export interface SongsOver extends DragPoint {
	/** The songs come from this window itself. */
	fromHere: boolean;
}

/** A module window that takes songs which the user drags onto it. */
export interface SongTarget {
	/** What the songs have to be over. */
	element: Element;
	/** `null` once they are no longer over it, also when they are let go there. */
	hover(over: SongsOver | null): void;
	/** Never without songs. */
	drop(songIds: string[], over: SongsOver): void;
}

const targets = new Set<SongTarget>();

/** Returns the function that takes the window away again. */
export function addSongTarget(target: SongTarget): () => void {
	targets.add(target);
	return () => targets.delete(target);
}

/** The window that takes songs at `x`, `y`. */
export function songTargetAt(x: number, y: number): SongTarget | undefined {
	const under = elementUnderToasts(x, y);
	return [...targets].find(({ element }) => element.contains(under));
}

/**
 * One drag of songs from a module window to another one, by the pointer. It stays within the page of
 * the app: a pointer drag can't get to another window (ADR 0004).
 */
export class SongDrag {
	readonly #songIds: () => Promise<string[]>;
	readonly #source: Element | null;
	#hovered: SongTarget | undefined;
	#label: string | undefined;
	/** Where the songs are, until they are let go. */
	#at: DragPoint | undefined;

	/**
	 * Only a drop that a window takes asks for the ids of the songs. `label` is what goes along with
	 * the pointer (`labelOfSongs`). When it rejects there is none. `source` is the element that the
	 * window they come from takes songs with, when it takes any.
	 */
	constructor(
		songIds: () => Promise<string[]>,
		label: string | Promise<string>,
		source: Element | null = null
	) {
		this.#songIds = songIds;
		this.#source = source;
		Promise.resolve(label).then(
			(text) => {
				this.#label = text;
				this.#showLabel();
			},
			() => {}
		);
	}

	move(at: DragPoint) {
		this.#at = at;
		this.#showLabel();
		this.#hover(at);
	}

	async drop(at: DragPoint) {
		this.#hover(at);
		const target = this.#hovered;
		this.cancel();
		if (!target) return;
		const songIds = await this.#songIds();
		if (songIds.length > 0 && targets.has(target)) target.drop(songIds, this.#over(target, at));
	}

	cancel() {
		this.#at = undefined;
		songDragLabel.hide();
		this.#leave();
	}

	#showLabel() {
		if (this.#at && this.#label) {
			songDragLabel.show({ text: this.#label, x: this.#at.x, y: this.#at.y });
		}
	}

	#hover(at: DragPoint) {
		const target = songTargetAt(at.x, at.y);
		if (target !== this.#hovered) this.#leave();
		this.#hovered = target;
		target?.hover(this.#over(target, at));
	}

	#leave() {
		this.#hovered?.hover(null);
		this.#hovered = undefined;
	}

	#over(target: SongTarget, at: DragPoint): SongsOver {
		return { ...at, fromHere: target.element === this.#source };
	}
}
