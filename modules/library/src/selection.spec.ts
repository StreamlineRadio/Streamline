import { describe, expect, it } from 'vitest';
import { Selection } from './selection.svelte';

describe('Selection', () => {
	it('starts empty, with no row to start a range from', () => {
		const selection = new Selection();

		expect(selection.size).toBe(0);
		expect(selection.ids).toEqual([]);
		expect(selection.anchor).toBeNull();
	});

	it('selects one row and drops the others', () => {
		const selection = new Selection();
		selection.only(10, 3);

		selection.only(11, 4);

		expect(selection.ids).toEqual([11]);
		expect(selection.has(10)).toBe(false);
		expect(selection.has(11)).toBe(true);
		expect(selection.anchor).toBe(4);
	});

	it('adds a row that is not selected and takes one that is, keeping the rest', () => {
		const selection = new Selection();
		selection.only(10, 3);

		selection.toggle(11, 4);
		expect(selection.ids).toEqual([10, 11]);
		expect(selection.anchor).toBe(4);
		selection.toggle(10, 3);

		expect(selection.ids).toEqual([11]);
	});

	it('puts a range in place of the selection, from the row it started at', () => {
		const selection = new Selection();
		selection.only(10, 3);

		selection.range([11, 12, 13], false);

		expect(selection.ids).toEqual([11, 12, 13]);
		expect(selection.anchor).toBe(3);
	});

	it('adds a range to the selection when asked to keep it', () => {
		const selection = new Selection();
		selection.only(10, 3);

		selection.range([10, 11, 12], true);
		selection.range([20, 21], true);

		expect(selection.ids).toEqual([10, 11, 12, 20, 21]);
	});

	it('selects all of a list, and starts ranges at its top', () => {
		const selection = new Selection();
		selection.only(10, 3);

		selection.selectAll([1, 2, 3]);

		expect(selection.ids).toEqual([1, 2, 3]);
		expect(selection.anchor).toBe(0);
	});

	it('clears the selection and the row a range starts at', () => {
		const selection = new Selection();
		selection.only(10, 3);

		selection.clear();

		expect(selection.size).toBe(0);
		expect(selection.anchor).toBeNull();
	});

	it('forgets the row a range starts at, and keeps the selection', () => {
		const selection = new Selection();
		selection.only(10, 3);

		selection.forgetAnchor();

		expect(selection.ids).toEqual([10]);
		expect(selection.anchor).toBeNull();
	});

	it('takes rows out of the selection', () => {
		const selection = new Selection();
		selection.selectAll([1, 2, 3, 4]);

		selection.drop([2, 4, 99]);

		expect(selection.ids).toEqual([1, 3]);
	});
});
