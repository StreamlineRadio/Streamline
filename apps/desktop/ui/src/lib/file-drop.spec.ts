import { describe, expect, it } from 'vitest';
import { readDropped, readOver } from './file-drop';

describe('readDropped', () => {
	it('reads the paths and the place of a drop', () => {
		expect(readDropped({ paths: ['/music/a.wav'], x: 40.5, y: 30, shift: false })).toEqual({
			paths: ['/music/a.wav'],
			x: 40.5,
			y: 30,
			shift: false
		});
	});

	it('reads whether Shift was held', () => {
		expect(readDropped({ paths: ['/music/a.wav'], x: 1, y: 2, shift: true })?.shift).toBe(true);
	});

	it('reads a drop without paths', () => {
		expect(readDropped({ paths: [], x: 0, y: 0, shift: false })).toEqual({
			paths: [],
			x: 0,
			y: 0,
			shift: false
		});
	});

	it('reads anything else as no drop', () => {
		for (const payload of [
			undefined,
			null,
			'/music/a.wav',
			{},
			{ paths: '/music/a.wav', x: 1, y: 1, shift: false },
			{ paths: ['/music/a.wav', 7], x: 1, y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: '1', y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: 1, y: Number.NaN, shift: false },
			{ paths: ['/music/a.wav'], x: Number.POSITIVE_INFINITY, y: 1, shift: false },
			{ paths: ['/music/a.wav'], x: 1, y: 1 },
			{ paths: ['/music/a.wav'], x: 1, y: 1, shift: 'yes' }
		]) {
			expect(readDropped(payload)).toBeNull();
		}
	});
});

describe('readOver', () => {
	it('reads where the cursor is while files are dragged over the window', () => {
		expect(readOver({ over: { x: 40.5, y: 30, dragged: null } })).toEqual({
			x: 40.5,
			y: 30,
			dragged: null
		});
	});

	it('reads whether files and folders are dragged, once the host knows', () => {
		const dragged = { files: false, folders: true };

		expect(readOver({ over: { x: 1, y: 2, dragged } })?.dragged).toEqual(dragged);
	});

	it('reads anything else than files and folders as not known', () => {
		for (const dragged of [undefined, 'files', {}, { files: true }, { files: 1, folders: 0 }]) {
			expect(readOver({ over: { x: 1, y: 2, dragged } })).toEqual({ x: 1, y: 2, dragged: null });
		}
	});

	it('reads no position when no files are over the window', () => {
		expect(readOver(undefined)).toBeNull();
		expect(readOver({})).toBeNull();
		expect(readOver({ over: null })).toBeNull();
	});

	it('reads anything else as no position', () => {
		for (const over of [
			'here',
			{},
			{ x: 1 },
			{ x: '1', y: 2 },
			{ x: Number.NaN, y: 2 },
			{ x: 1, y: Number.POSITIVE_INFINITY }
		]) {
			expect(readOver({ over })).toBeNull();
		}
	});
});
