import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PageQuestion } from './port-messages';
import { DRAG_THRESHOLD, dragSongsOut } from './song-drags';

const SONG = 'd2cb26a4358f79c069d3542f5dfec22b';
const at = (x: number, y: number, held = {}) => ({ x, y, shift: false, copy: false, ...held });

let told: PageQuestion[];
let answer: () => Promise<unknown>;
let list: HTMLElement;
let row: HTMLElement;
const songsAt = vi.fn<(pressed: Element) => string[]>();
let stopDragging: () => void;

const pointer = (type: string, x: number, y: number, more: PointerEventInit = {}) => {
	const event = new PointerEvent(type, {
		clientX: x,
		clientY: y,
		pointerId: 1,
		isPrimary: true,
		bubbles: true,
		cancelable: true,
		...more
	});
	(type === 'pointerdown' ? row : window).dispatchEvent(event);
	return event;
};

const kinds = () => told.map(({ kind }) => kind);

describe('songs that the user drags out of the page of a module', () => {
	beforeEach(() => {
		told = [];
		answer = async () => null;
		document.body.innerHTML = '<ul><li>Song <input></li></ul>';
		list = document.querySelector('ul')!;
		row = document.querySelector('li')!;
		songsAt.mockReset().mockReturnValue([SONG]);
		stopDragging = dragSongsOut(list, songsAt, {
			tell: (question) => told.push(question),
			ask(question) {
				told.push(question);
				return answer();
			}
		});
	});

	afterEach(() => {
		stopDragging();
		document.body.innerHTML = '';
		vi.restoreAllMocks();
	});

	it('go along once the pointer is a few pixels from where it was pressed', () => {
		pointer('pointerdown', 10, 10);
		pointer('pointermove', 10 + DRAG_THRESHOLD - 1, 10);
		expect(kinds()).toEqual(['pressSongs']);
		expect(songsAt).not.toHaveBeenCalled();

		pointer('pointermove', 10, 10 + DRAG_THRESHOLD);
		expect(songsAt).toHaveBeenCalledExactlyOnceWith(row);
		pointer('pointermove', -20, 40, { shiftKey: true });
		pointer('pointerup', -30, 50, { ctrlKey: true });

		expect(told).toEqual([
			{ kind: 'pressSongs' },
			{ kind: 'dragSongs', songIds: [SONG], at: at(10, 14) },
			{ kind: 'moveSongs', at: at(-20, 40, { shift: true }) },
			{ kind: 'dropSongs', at: at(-30, 50, { copy: true }) }
		]);
	});

	it('are dropped once, and the page has its pointer back', () => {
		pointer('pointerdown', 10, 10);
		pointer('pointermove', 10, 20);
		expect(document.documentElement.style.cursor).toBe('grabbing');
		pointer('pointerup', 10, 30);

		pointer('pointermove', 10, 40);
		pointer('pointerup', 10, 40);

		expect(kinds()).toEqual(['pressSongs', 'dragSongs', 'dropSongs']);
		expect(document.documentElement.style.cursor).toBe('');
	});

	it.each([
		['Escape', () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))],
		['a pointer that is lost', () => pointer('pointercancel', 0, 0)],
		['the module that stops it', () => stopDragging()]
	])('go nowhere after %s', (_name, cancel) => {
		pointer('pointerdown', 10, 10);
		pointer('pointermove', 10, 20);

		cancel();
		pointer('pointermove', 10, 30);
		pointer('pointerup', 10, 30);

		expect(kinds()).toEqual(['pressSongs', 'dragSongs', 'cancelSongs']);
	});

	it('stay when the module has none for what was pressed', () => {
		songsAt.mockReturnValue([]);

		pointer('pointerdown', 10, 10);
		pointer('pointermove', 10, 20);
		pointer('pointermove', 10, 30);
		pointer('pointerup', 10, 30);

		expect(songsAt).toHaveBeenCalledOnce();
		expect(kinds()).toEqual(['pressSongs']);
	});

	it('stay with another button, another finger or in a text field', () => {
		pointer('pointerdown', 10, 10, { button: 2 });
		pointer('pointerdown', 10, 10, { isPrimary: false });
		row = document.querySelector('input')!;
		pointer('pointerdown', 10, 10);
		pointer('pointermove', 10, 30);

		expect(told).toEqual([]);
	});

	it('stay after a press that was no drag', () => {
		pointer('pointerdown', 10, 10);
		pointer('pointerup', 11, 10);
		pointer('pointermove', 10, 40);

		expect(kinds()).toEqual(['pressSongs']);
	});

	it('stay when the window around the page refuses, and the console says why', async () => {
		const log = vi.spyOn(console, 'error').mockImplementation(() => {});
		const denied = Object.assign(new Error('denied'), { kind: 'denied' });
		answer = () => Promise.reject(denied);

		pointer('pointerdown', 10, 10);
		pointer('pointermove', 10, 20);
		await vi.waitFor(() => expect(log).toHaveBeenCalledOnce());
		pointer('pointermove', 10, 30);

		expect(log.mock.calls[0][1]).toBe(denied);
		expect(kinds()).toEqual(['pressSongs', 'dragSongs']);
	});

	it('take no text or image of the page along', () => {
		const isRefused = (type: string) => {
			const event = new Event(type, { bubbles: true, cancelable: true });
			row.dispatchEvent(event);
			return event.defaultPrevented;
		};
		pointer('pointerdown', 10, 10);
		expect([isRefused('selectstart'), isRefused('dragstart')]).toEqual([true, true]);

		pointer('pointerup', 10, 10);
		expect([isRefused('selectstart'), isRefused('dragstart')]).toEqual([false, false]);
	});

	it('are no click on what they are let go over, and the next click is', async () => {
		const clicked = vi.fn();
		list.addEventListener('click', clicked);
		pointer('pointerdown', 10, 10);
		pointer('pointermove', 10, 20);
		pointer('pointerup', 10, 20);

		row.click();
		expect(clicked).not.toHaveBeenCalled();
		await new Promise((resolve) => setTimeout(resolve, 1));
		row.click();

		expect(clicked).toHaveBeenCalledOnce();
	});
});
