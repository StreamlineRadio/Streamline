import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { SvelteSet } from 'svelte/reactivity';
import { describe, expect, it, vi } from 'vitest';
import type { FolderLine, FolderNode } from './folder-tree';
import FolderTree from './FolderTree.svelte';
import { ALL_MEDIA } from './types';

vi.mock('interactjs', () => {
	const interactable = {
		styleCursor: () => interactable,
		draggable: () => interactable,
		unset() {}
	};
	return { default: () => interactable };
});

const node = (id: string, name: string, children: FolderNode[] = []): FolderNode => ({
	id,
	name,
	children
});

const folders = [
	node('show', 'Show', [
		node('jingles', 'Jingles', [node('short', 'Short')]),
		node('news', 'News')
	]),
	node('pop', 'Pop')
];

function renderTree(
	props: {
		openFolderId?: string;
		highlightId?: string | null;
		folders?: FolderNode[];
		line?: FolderLine | null;
	} = {}
) {
	const onopen = vi.fn();
	const onmenu = vi.fn();
	const onnewfolder = vi.fn();
	const rendered = render(FolderTree, {
		folders: props.folders ?? folders,
		openFolderId: props.openFolderId ?? ALL_MEDIA,
		highlightId: props.highlightId ?? null,
		line: props.line ?? null,
		outlined: false,
		expanded: new SvelteSet<string>(),
		folderDrag: { begin: () => false, move() {}, drop() {}, cancel() {} },
		onopen,
		onmenu,
		onnewfolder
	});
	return { ...rendered, onopen, onmenu, onnewfolder };
}

const tree = () => screen.getByRole('navigation', { name: 'Folders' });
const shownNames = () =>
	within(tree())
		.getAllByRole('listitem')
		.map((item) => item.textContent?.trim());

describe('FolderTree', () => {
	it('shows All media above the folders, each level in the order it is given, with the subfolders folded away', () => {
		renderTree();

		expect(shownNames()).toEqual(['All media', 'Show', 'Pop']);
		expect(screen.getByRole('button', { name: 'All media' })).toHaveAttribute(
			'aria-current',
			'true'
		);
	});

	it('unfolds a folder to show its subfolders at any depth, each a step further in', async () => {
		renderTree();

		await fireEvent.click(screen.getByRole('button', { name: 'Show the subfolders of Show' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Show the subfolders of Jingles' }));

		expect(shownNames()).toEqual(['All media', 'Show', 'Jingles', 'Short', 'News', 'Pop']);
		const indent = (name: string) =>
			screen.getByRole('button', { name }).closest('li')!.style.paddingLeft;
		expect([indent('Show'), indent('Jingles'), indent('Short')]).toEqual(['0px', '12px', '24px']);
		expect(screen.getByRole('button', { name: 'Hide the subfolders of Show' })).toHaveAttribute(
			'aria-expanded',
			'true'
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Hide the subfolders of Show' }));

		expect(shownNames()).toEqual(['All media', 'Show', 'Pop']);
	});

	describe('the chevron of a folder', () => {
		const chevron = (name: string) =>
			screen.getByRole('button', { name }).querySelector('svg')!.getAttribute('data-icon');

		it('points right while the folder is folded and down while it is unfolded', async () => {
			renderTree();
			expect(chevron('Show the subfolders of Show')).toBe('chevron-right');

			await fireEvent.click(screen.getByRole('button', { name: 'Show the subfolders of Show' }));
			expect(chevron('Hide the subfolders of Show')).toBe('chevron-down');

			await fireEvent.click(screen.getByRole('button', { name: 'Hide the subfolders of Show' }));
			expect(chevron('Show the subfolders of Show')).toBe('chevron-right');
		});

		it('points down for the folders that unfold to the open folder', async () => {
			renderTree({ openFolderId: 'short' });

			expect(chevron('Hide the subfolders of Show')).toBe('chevron-down');
			expect(chevron('Hide the subfolders of Jingles')).toBe('chevron-down');
		});
	});

	it('opens with the folders above the open folder unfolded, and marks the open one', () => {
		renderTree({ openFolderId: 'short' });

		expect(shownNames()).toEqual(['All media', 'Show', 'Jingles', 'Short', 'News', 'Pop']);
		expect(screen.getByRole('button', { name: 'Short' })).toHaveAttribute('aria-current', 'true');
		expect(screen.getByRole('button', { name: 'All media' })).not.toHaveAttribute('aria-current');
	});

	it('keeps a folder the user folded away folded when the library changes, until another folder opens', async () => {
		const { rerender } = renderTree({ openFolderId: 'short' });
		await fireEvent.click(screen.getByRole('button', { name: 'Hide the subfolders of Show' }));

		await rerender({ folders: structuredClone(folders) });

		expect(shownNames()).toEqual(['All media', 'Show', 'Pop']);
		await rerender({ openFolderId: 'news' });
		expect(shownNames()).toEqual(['All media', 'Show', 'Jingles', 'Short', 'News', 'Pop']);
	});

	it('unfolds to the open folder once the folders are there', async () => {
		const { rerender } = renderTree({ openFolderId: 'short', folders: [] });
		expect(shownNames()).toEqual(['All media']);

		await rerender({ folders });

		expect(shownNames()).toEqual(['All media', 'Show', 'Jingles', 'Short', 'News', 'Pop']);
	});

	it('opens a folder or All media when it is clicked', async () => {
		const { onopen } = renderTree();

		await fireEvent.click(screen.getByRole('button', { name: 'Pop' }));
		await fireEvent.click(screen.getByRole('button', { name: 'All media' }));

		expect(onopen.mock.calls).toEqual([['pop'], [ALL_MEDIA]]);
	});

	it('asks for the menu of a folder or of All media on a right click', async () => {
		const { onmenu } = renderTree();

		await fireEvent.contextMenu(screen.getByRole('button', { name: 'Pop' }), {
			clientX: 30,
			clientY: 40
		});
		await fireEvent.contextMenu(screen.getByRole('button', { name: 'All media' }), {
			clientX: 5,
			clientY: 6
		});

		expect(onmenu.mock.calls.map(([folderId, at]) => [folderId, at])).toEqual([
			['pop', { x: 30, y: 40 }],
			[ALL_MEDIA, { x: 5, y: 6 }]
		]);
	});

	it('lights up the folder something dragged would land in, without moving a row', async () => {
		const { rerender } = renderTree();
		const before = screen.getByRole('button', { name: 'Pop' }).closest('li')!.className;

		await rerender({ highlightId: 'pop' });

		const row = screen.getByRole('button', { name: 'Pop' }).closest('li')!;
		expect(row).toHaveAttribute('data-highlighted');
		expect(row.className).toContain('ring-');
		expect(row.className.replace(/\s+/g, ' ')).not.toBe(before.replace(/\s+/g, ' '));
		expect(screen.getByRole('button', { name: 'Show' }).closest('li')).not.toHaveAttribute(
			'data-highlighted'
		);
	});

	it('keeps the order of the folders it is given, not the order of their names', () => {
		renderTree({ folders: [node('pop', 'Pop'), node('show', 'Show'), node('a', 'A')] });

		expect(shownNames()).toEqual(['All media', 'Pop', 'Show', 'A']);
	});

	it('gives the menu a right click on the empty part of the tree, and on the rest of a row, as no folder or that folder', async () => {
		const { onmenu } = renderTree();

		await fireEvent.contextMenu(screen.getByRole('list'), { clientX: 7, clientY: 8 });
		await fireEvent.contextMenu(screen.getByRole('button', { name: 'Pop' }).closest('li')!, {
			clientX: 9,
			clientY: 10
		});

		expect(onmenu.mock.calls.map(([folderId, at]) => [folderId, at])).toEqual([
			[null, { x: 7, y: 8 }],
			['pop', { x: 9, y: 10 }]
		]);
	});

	describe('the line a folder would be dropped at', () => {
		const line = (overrides: Partial<FolderLine>): FolderLine => ({
			parentId: null,
			beforeId: 'pop',
			rowId: 'pop',
			edge: 'above',
			depth: 0,
			...overrides
		});
		const lineOf = () => document.querySelector<HTMLElement>('[data-folder-drop-line]');

		it('draws no line without one', () => {
			renderTree();

			expect(lineOf()).toBeNull();
		});

		it('draws it at the top or the bottom of its row, as far in as its level', async () => {
			const { rerender } = renderTree();

			await rerender({ line: line({ edge: 'above' }) });
			expect(lineOf()!.closest('li')).toBe(
				screen.getByRole('button', { name: 'Pop' }).closest('li')
			);
			expect(lineOf()).toHaveAttribute('data-edge', 'above');
			expect(lineOf()).toHaveClass('top-0');

			await rerender({ line: line({ edge: 'below', depth: 2 }) });
			expect(lineOf()).toHaveAttribute('data-edge', 'below');
			expect(lineOf()).toHaveClass('bottom-0');
			expect(lineOf()!.style.left).toBe('24px');
		});

		it('takes up no room: the rows keep their place and their classes while it shows', async () => {
			const { rerender } = renderTree();
			const rowClasses = () =>
				[...document.querySelectorAll('[data-folder-id]')].map((row) => row.className);
			const namesBefore = shownNames();
			const classesBefore = rowClasses();

			await rerender({ line: line({}) });

			expect(shownNames()).toEqual(namesBefore);
			expect(rowClasses()).toEqual(classesBefore);
			expect(lineOf()).toHaveClass('absolute', 'pointer-events-none');
		});
	});

	it('creates a new folder from its button', async () => {
		const { onnewfolder } = renderTree();

		await fireEvent.click(screen.getByRole('button', { name: 'New folder' }));

		expect(onnewfolder).toHaveBeenCalledOnce();
	});
});
