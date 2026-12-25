import { tick } from 'svelte';
import { m } from './paraglide/messages.js';
import type { Selection } from './selection.svelte';
import type { LibraryHost } from './types';
import { changeErrorToast, type Said } from './words';

/** More entries than a list holds: the host answers with the ones there are. */
const EVERY_ENTRY = 2 ** 32 - 1;

/** A selected song and the row it is in. */
type SelectedRow = { index: number; entryId: number };
/** A press of Alt+Up or Down, with the list and the songs selected at the press. */
type KeyMove = { folderId: string; selected: Set<number>; step: 1 | -1; version: number };

/** What the moves with the keys use of the Library. */
interface KeyMovesContext {
	readonly host: LibraryHost;
	readonly shownFolderId: string;
	readonly hasSearchText: boolean;
	readonly listElement: HTMLElement | undefined;
	selection: Selection;
	say(toasts: Said[]): void;
	moveSelected(folderId: string, entryIds: number[], line: number): Promise<boolean>;
	revealRow(index: number): void;
}

/** Moves the selected songs one place with Alt+Up and Down, one press after the other. */
export function createKeyMoves(library: KeyMovesContext) {
	const { selection, say, moveSelected, revealRow } = library;

	/** A move with the keys runs or waits. A key held down must not add to them. */
	let isMovingWithKeys = false;
	/** The presses of Alt+Up and Down that wait for the move before them. */
	let waitingKeyMoves: KeyMove[] = [];

	/** The rows that sit next to each other, as one group each. */
	function groupsOf(rows: SelectedRow[]): SelectedRow[][] {
		const groups: SelectedRow[][] = [];
		for (const row of rows) {
			const group = groups[groups.length - 1];
			if (group && group[group.length - 1].index === row.index - 1) group.push(row);
			else groups.push([row]);
		}
		return groups;
	}

	/** The list as the host has it right now. */
	async function currentEntryIds(folderId: string): Promise<number[] | undefined> {
		try {
			return await library.host.entryIds(folderId, '', 0, EVERY_ENTRY);
		} catch (err) {
			console.warn('cannot read the list', err);
			say([changeErrorToast(err, m.library_move_failed())]);
			return undefined;
		}
	}

	/**
	 * Where the entries are in `current`, if they are still next to each other and the song they would
	 * pass is not selected too. If not, they stay where they are, so the selected songs keep their order.
	 */
	function spanToMove(
		entryIds: number[],
		current: number[],
		selected: Set<number>,
		step: 1 | -1
	): { first: number; last: number } | undefined {
		const first = current.indexOf(entryIds[0]);
		const isTogether =
			first >= 0 && entryIds.every((entryId, offset) => current[first + offset] === entryId);
		if (!isTogether) return undefined;
		const last = first + entryIds.length - 1;
		const passed = current[step === -1 ? first - 1 : last + 1];
		return passed === undefined || selected.has(passed) ? undefined : { first, last };
	}

	/**
	 * Alt+Up or Down moves the selected songs one place. Every press counts: one that comes while songs
	 * move waits for its turn. A key held down does not, so it stops when it is let go. A move that fails
	 * drops the presses that wait, and so does closing the library.
	 */
	function pressToMoveByOne(step: 1 | -1, isHeldDown: boolean) {
		if (library.hasSearchText || selection.size === 0 || (isHeldDown && isMovingWithKeys)) return;
		waitingKeyMoves.push({
			folderId: library.shownFolderId,
			selected: new Set(selection.ids),
			step,
			version: selection.version
		});
		if (!isMovingWithKeys) void runKeyMoves();
	}

	/** A sort, a shuffle, an undo or a drop that orders a list was meant for the list as it is after the presses before it, so those presses give up. */
	function dropWaitingKeyMoves(folderId: string) {
		waitingKeyMoves = waitingKeyMoves.filter((waiting) => waiting.folderId !== folderId);
	}

	/** For when the Library closes. */
	function dropAllWaitingKeyMoves() {
		waitingKeyMoves = [];
	}

	async function runKeyMoves() {
		isMovingWithKeys = true;
		try {
			for (let next = waitingKeyMoves.shift(); next; next = waitingKeyMoves.shift()) {
				if (!(await moveByOne(next))) return;
			}
		} finally {
			waitingKeyMoves = [];
			isMovingWithKeys = false;
		}
	}

	/**
	 * Moves every selected song one place, so the gaps between them stay. Songs that sit next to each
	 * other move together, and the songs against the top or bottom stay where they are. The host says
	 * where each block is: the list may change between two moves, and the rows on screen may still be
	 * from before the last one. False when a move failed, so the presses that wait are dropped.
	 */
	async function moveByOne({ folderId, selected, step, version }: KeyMove): Promise<boolean> {
		const everyEntry = await currentEntryIds(folderId);
		if (!everyEntry) return false;
		const rows = everyEntry.flatMap((entryId, index) =>
			selected.has(entryId) ? [{ index, entryId }] : []
		);
		const groups = groupsOf(rows).filter((group) =>
			step === -1 ? group[0].index > 0 : group[group.length - 1].index < everyEntry.length - 1
		);
		const moved: { first: number; last: number }[] = [];
		for (const [turn, group] of groups.entries()) {
			const entryIds = group.map((row) => row.entryId);
			let span: { first: number; last: number } | undefined = {
				first: group[0].index,
				last: group[group.length - 1].index
			};
			if (turn > 0) {
				const current = await currentEntryIds(folderId);
				if (!current) return false;
				span = spanToMove(entryIds, current, selected, step);
			}
			if (!span) continue;
			if (!(await moveSelected(folderId, entryIds, step === -1 ? span.first - 1 : span.last + 2))) {
				return false;
			}
			moved.push(span);
		}
		if (moved.length === 0 || selection.version !== version) return true;
		const movedTo = step === -1 ? moved[0].first - 1 : moved[moved.length - 1].last + 1;
		revealRow(movedTo);
		await tick();
		library.listElement?.querySelector<HTMLElement>(`li[data-index="${movedTo}"] button`)?.focus();
		return true;
	}

	return { pressToMoveByOne, dropWaitingKeyMoves, dropAllWaitingKeyMoves };
}

export type KeyMoves = ReturnType<typeof createKeyMoves>;
