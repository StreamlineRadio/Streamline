import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SongDrag, addSongTarget, type DragPoint } from './song-drag';

const at = (x: number, y = 0): DragPoint => ({ x, y, shift: false, copy: false });

/** Three windows of 100 pixels wide beside each other. jsdom has no layout. */
const windows = Array.from({ length: 3 }, () => document.createElement('section'));

const stopTaking: (() => void)[] = [];

function takingSongs(element: Element) {
	const target = { element, hover: vi.fn(), drop: vi.fn() };
	const stop = addSongTarget(target);
	stopTaking.push(stop);
	return { ...target, stop };
}

const dragOf = (...songIds: string[]) => new SongDrag(async () => songIds);

describe('SongDrag', () => {
	beforeEach(() => {
		document.elementsFromPoint = (x) => windows.slice(Math.floor(x / 100), Math.floor(x / 100) + 1);
	});

	afterEach(() => stopTaking.splice(0).forEach((stop) => stop()));

	it('tells a window that songs are over it, and when they are gone again', () => {
		const [left, right] = [takingSongs(windows[0]), takingSongs(windows[1])];
		const drag = dragOf('a');

		drag.move(at(10));
		drag.move(at(20));
		drag.move(at(120));

		expect(left.hover.mock.calls).toEqual([[at(10)], [at(20)], [null]]);
		expect(right.hover.mock.calls).toEqual([[at(120)]]);
	});

	it('gives the songs to the window that they are let go over, which first hears that they are gone', async () => {
		const deck = takingSongs(windows[1]);
		deck.drop.mockImplementation(() => expect(deck.hover).toHaveBeenLastCalledWith(null));
		const drag = dragOf('a', 'b');
		const letGo = { x: 130, y: 5, shift: true, copy: false };

		drag.move(at(120));
		await drag.drop(letGo);

		expect(deck.drop).toHaveBeenCalledExactlyOnceWith(['a', 'b'], letGo);
	});

	it('drops nothing over a window that takes no songs, and nobody is asked for them', async () => {
		const deck = takingSongs(windows[0]);
		const songIds = vi.fn(async () => ['a']);
		const drag = new SongDrag(songIds);

		drag.move(at(10));
		await drag.drop(at(210));

		expect(songIds).not.toHaveBeenCalled();
		expect(deck.hover).toHaveBeenLastCalledWith(null);
		expect(deck.drop).not.toHaveBeenCalled();
	});

	it('drops nothing when it is cancelled', () => {
		const deck = takingSongs(windows[0]);
		const drag = dragOf('a');

		drag.move(at(10));
		drag.cancel();
		drag.cancel();

		expect(deck.hover.mock.calls).toEqual([[at(10)], [null]]);
	});

	it('drops nothing when there are no songs any more', async () => {
		const deck = takingSongs(windows[0]);

		await dragOf().drop(at(10));

		expect(deck.drop).not.toHaveBeenCalled();
	});

	it('leaves a window alone that went away while the songs were over it, or were looked up', async () => {
		const deck = takingSongs(windows[0]);
		const drag = dragOf('a');
		drag.move(at(10));

		const dropped = drag.drop(at(10));
		deck.stop();
		await dropped;
		await drag.drop(at(10));

		expect(deck.drop).not.toHaveBeenCalled();
	});

	it('says so when the songs can not be looked up', async () => {
		takingSongs(windows[0]);
		const drag = new SongDrag(() => Promise.reject(new Error('no disk')));

		await expect(drag.drop(at(10))).rejects.toThrow('no disk');
	});

	it('sees the window under a message', () => {
		const deck = takingSongs(windows[0]);
		const toast = document.createElement('p');
		toast.dataset.moduleToasts = '';
		document.elementsFromPoint = () => [toast, windows[0]];

		dragOf('a').move(at(10));

		expect(deck.hover).toHaveBeenCalledOnce();
	});
});
