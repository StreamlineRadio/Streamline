import { afterEach, describe, expect, it, vi } from 'vitest';
import { addSongDropTarget, songDropTargetAt, type SongDropTarget } from './song-drop-targets';

const windowWith = (element: Element): SongDropTarget => ({
	holds: (under) => element.contains(under),
	hover: vi.fn(() => null)
});

describe('the Library windows songs can be dropped on', () => {
	const removals: (() => void)[] = [];

	afterEach(() => {
		removals.splice(0).forEach((remove) => remove());
	});

	it('finds the other window under the pointer, never the one the drag started in', () => {
		const first = document.createElement('section');
		const second = document.createElement('section');
		const inSecond = second.appendChild(document.createElement('li'));
		const one = windowWith(first);
		const other = windowWith(second);
		removals.push(addSongDropTarget(one), addSongDropTarget(other));
		document.elementFromPoint = vi.fn(() => inSecond);

		expect(songDropTargetAt({ x: 5, y: 5 }, one)).toBe(other);
		expect(songDropTargetAt({ x: 5, y: 5 }, other)).toBeUndefined();
	});

	it('forgets a window that went', () => {
		const element = document.createElement('section');
		const gone = windowWith(element);
		addSongDropTarget(gone)();
		document.elementFromPoint = vi.fn(() => element);

		expect(songDropTargetAt({ x: 5, y: 5 }, windowWith(document.body))).toBeUndefined();
	});
});
