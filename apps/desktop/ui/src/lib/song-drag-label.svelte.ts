import { m } from '../paraglide/messages.js';
import { getLocale } from '../paraglide/runtime.js';

interface Label {
	text: string;
	/** Where the pointer is. */
	x: number;
	y: number;
}

let label = $state.raw<Label | null>(null);

/** What goes along with the pointer while the user drags songs. `SongDragLabel` draws it. */
export const songDragLabel = {
	get current() {
		return label;
	},
	show(next: Label) {
		label = next;
	},
	hide() {
		label = null;
	}
};

/** The title of a single song when it is known, and otherwise how many songs there are. */
export function labelOfSongs(count: number, title?: string | null): string {
	if (count === 1 && title?.trim()) return title;
	return m.dragged_songs({ count, total: new Intl.NumberFormat(getLocale()).format(count) });
}
