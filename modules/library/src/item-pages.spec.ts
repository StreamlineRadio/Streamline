import { afterEach, describe, expect, it, vi } from 'vitest';
import { ItemPages, PAGE_SIZE } from './item-pages.svelte';
import type { ItemPage, LibraryItem } from './types';

const item = (index: number, text = ''): LibraryItem => ({
	entryId: index + 1,
	songId: `song-${index}`,
	title: `${text}song ${index}`,
	path: `/music/${index}.mp3`,
	missing: false,
	unplayable: false,
	stopsEarly: false
});

/** The page the host answers for `offset`, from a list of `total` items. */
const pageAt = (offset: number, total: number, text = ''): ItemPage => ({
	items: Array.from({ length: Math.max(0, Math.min(PAGE_SIZE, total - offset)) }, (_, index) =>
		item(offset + index, text)
	),
	total
});

/** A host whose answers wait until the test lets them through. */
function slowHost(total = 1_000) {
	const asked: {
		text: string;
		offset: number;
		answer: (page?: ItemPage) => void;
		fail: () => void;
	}[] = [];
	const fetchPage = vi.fn(
		(text: string, offset: number) =>
			new Promise<ItemPage>((resolve, reject) => {
				asked.push({
					text,
					offset,
					answer: (page = pageAt(offset, total, text)) => resolve(page),
					fail: () => reject(new Error('the host failed'))
				});
			})
	);
	return { asked, fetchPage };
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('ItemPages', () => {
	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('knows nothing until the first page is there', async () => {
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);

		pages.show(0, 20);

		expect(pages.total).toBeUndefined();
		expect(pages.itemAt(0)).toBeUndefined();
		host.asked[0].answer();
		await settle();
		expect(pages.total).toBe(1_000);
		expect(pages.itemAt(0)?.title).toBe('song 0');
		expect(pages.itemAt(199)?.title).toBe('song 199');
		expect(pages.itemAt(200)).toBeUndefined();
	});

	it('asks for the pages that hold the rows, one at a time and the first row first', async () => {
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);

		pages.show(190, 410);

		expect(host.asked.map((asked) => asked.offset)).toEqual([0]);
		host.asked[0].answer();
		await settle();
		expect(host.asked.map((asked) => asked.offset)).toEqual([0, 200]);
		host.asked[1].answer();
		await settle();
		host.asked[2].answer();
		await settle();
		expect(host.asked.map((asked) => asked.offset)).toEqual([0, 200, 400]);
		expect(pages.itemAt(205)?.title).toBe('song 205');
		expect(pages.itemAt(405)?.title).toBe('song 405');
	});

	it('does not ask again for a page it has', async () => {
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);
		host.asked[0].answer();
		await settle();

		pages.show(5, 40);
		await settle();

		expect(host.fetchPage).toHaveBeenCalledTimes(1);
	});

	it('skips the pages the rows have moved past while it waits', async () => {
		const host = slowHost(10_000);
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);

		pages.show(4_000, 4_020);
		host.asked[0].answer();
		await settle();

		expect(host.asked.map((asked) => asked.offset)).toEqual([0, 4_000]);
	});

	it('keeps the items of the old text until the new text has an answer, then replaces them', async () => {
		const host = slowHost(1_000);
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);
		host.asked[0].answer();
		await settle();
		pages.show(400, 420);
		await settle();
		host.asked[1].answer();
		await settle();

		pages.search('help');

		expect(pages.itemAt(0)?.title).toBe('song 0');
		expect(pages.total).toBe(1_000);
		expect(host.asked.at(-1)).toMatchObject({ text: 'help', offset: 0 });
		host.asked.at(-1)?.answer(pageAt(0, 3, 'help '));
		await settle();
		expect(pages.total).toBe(3);
		expect(pages.itemAt(0)?.title).toBe('help song 0');
		expect(pages.itemAt(400)).toBeUndefined();
	});

	it('forgets the items of another list at once, lists it from the top, and drops an answer for the old list', async () => {
		const host = slowHost(1_000);
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);
		host.asked[0].answer();
		await settle();
		pages.show(400, 420);

		pages.reopen();

		expect(pages.itemAt(0)).toBeUndefined();
		expect(pages.total).toBe(1_000);
		host.asked[1].answer();
		await settle();
		expect(pages.itemAt(400)).toBeUndefined();
		expect(host.asked.at(-1)).toMatchObject({ text: '', offset: 0 });
		host.asked.at(-1)?.answer(pageAt(0, 3, 'other '));
		await settle();
		expect(pages.total).toBe(3);
		expect(pages.itemAt(0)?.title).toBe('other song 0');
	});

	it('drops the answer to a text that was changed while it was asked', async () => {
		const host = slowHost(1_000);
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);

		pages.search('he');
		pages.search('help');
		host.asked[0].answer(pageAt(0, 1_000));
		await settle();

		expect(pages.total).toBeUndefined();
		expect(host.asked.map(({ text }) => text)).toEqual(['', 'help']);
		host.asked[1].answer(pageAt(0, 2, 'help '));
		await settle();
		expect(pages.total).toBe(2);
		expect(host.asked).toHaveLength(2);
	});

	it('asks for the same text once', async () => {
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);
		host.asked[0].answer();
		await settle();

		pages.search('');

		await settle();
		expect(host.fetchPage).toHaveBeenCalledTimes(1);
	});

	it('asks again for the pages in view when the library changed, and keeps the old items meanwhile', async () => {
		const host = slowHost(1_000);
		const pages = new ItemPages(host.fetchPage);
		pages.show(190, 410);
		for (let answered = 0; answered < 3; answered++) {
			host.asked[answered].answer();
			await settle();
		}
		pages.show(210, 230);

		pages.refresh();

		expect(pages.itemAt(205)?.title).toBe('song 205');
		expect(host.asked.slice(3).map((asked) => asked.offset)).toEqual([200]);
		host.asked[3].answer(pageAt(200, 1_200));
		await settle();
		expect(pages.total).toBe(1_200);
		expect(pages.itemAt(0)).toBeUndefined();
		expect(pages.itemAt(405)).toBeUndefined();
		expect(host.fetchPage).toHaveBeenCalledTimes(4);
	});

	it('says when a page could not be read, keeps what it has, and asks again at the next show', async () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);
		host.asked[0].answer();
		await settle();
		pages.show(200, 220);
		host.asked[1].fail();
		await settle();

		expect(pages.failed).toBe(true);
		expect(pages.itemAt(0)?.title).toBe('song 0');
		pages.show(201, 221);
		expect(host.asked.map((asked) => asked.offset)).toEqual([0, 200, 200]);
		host.asked[2].answer();
		await settle();
		expect(pages.failed).toBe(false);
		expect(pages.itemAt(205)?.title).toBe('song 205');
	});

	it('goes on to the list that shows when a page of the list before it could not be read', async () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);
		pages.reopen();

		host.asked[0].fail();
		await settle();

		expect(pages.failed).toBe(false);
		expect(host.asked).toHaveLength(2);
		host.asked[1].answer();
		await settle();
		expect(pages.itemAt(0)?.title).toBe('song 0');
	});

	it('keeps no more than a few pages, the ones nearest the rows', async () => {
		const host = slowHost(100_000);
		const pages = new ItemPages(host.fetchPage);
		for (let page = 0; page < 10; page++) {
			pages.show(page * PAGE_SIZE, page * PAGE_SIZE + 20);
			host.asked.at(-1)?.answer();
			await settle();
		}

		expect(pages.itemAt(9 * PAGE_SIZE)).toBeDefined();
		expect(pages.itemAt(0)).toBeUndefined();
	});

	it('finds the row of an entry in the pages it has, and nowhere else', async () => {
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);
		pages.show(PAGE_SIZE, PAGE_SIZE + 5);
		host.asked[0].answer();
		await settle();

		expect(pages.indexOf(PAGE_SIZE + 3)).toBe(PAGE_SIZE + 2);
		expect(pages.indexOf(7)).toBeUndefined();
		expect(pages.indexOf(99_999)).toBeUndefined();
	});

	it('says when the pages that are asked for are there, and at once when none are', async () => {
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);
		await pages.settled();
		pages.show(190, 410);
		let isSettled = false;
		void pages.settled().then(() => (isSettled = true));

		host.asked[0].answer();
		await settle();
		host.asked[1].answer();
		await settle();
		expect(isSettled).toBe(false);
		host.asked[2].answer();
		await settle();

		expect(isSettled).toBe(true);
		await pages.settled();
	});

	it('says that it is done also when a page could not be read', async () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		const host = slowHost();
		const pages = new ItemPages(host.fetchPage);
		pages.show(0, 20);
		let isSettled = false;
		void pages.settled().then(() => (isSettled = true));

		host.asked[0].fail();
		await settle();

		expect(isSettled).toBe(true);
		expect(pages.itemAt(0)).toBeUndefined();
	});
});
