import { beforeEach, describe, expect, it, vi } from 'vitest';
import { SongSearch } from './song-search.svelte';
import type { SongPage } from './types';

const pageOf = (...titles: string[]): SongPage => ({
	songs: titles.map((title) => ({
		id: title,
		title,
		artist: null,
		album: null,
		durationSec: null,
		path: `/music/${title}.mp3`
	})),
	total: titles.length
});

describe('SongSearch', () => {
	let answers: Array<{ resolve: (page: SongPage) => void; reject: (err: unknown) => void }>;
	const hostSearch = vi.fn<(text: string) => Promise<SongPage>>(
		() => new Promise((resolve, reject) => answers.push({ resolve, reject }))
	);

	beforeEach(() => {
		answers = [];
		hostSearch.mockClear();
	});

	it('has no page until the host answers', async () => {
		const search = new SongSearch(hostSearch);

		const refreshed = search.refresh();
		expect(search.page).toBeUndefined();
		answers[0].resolve(pageOf('Help!'));
		await refreshed;

		expect(search.page).toEqual(pageOf('Help!'));
	});

	it('runs one search at a time, and then only the last text', async () => {
		const search = new SongSearch(hostSearch);
		const refreshed = search.refresh();
		for (const text of ['h', 'he', 'hel']) {
			search.text = text;
			search.refresh();
		}
		expect(hostSearch).toHaveBeenCalledTimes(1);

		answers[0].resolve(pageOf('Everything'));
		await vi.waitFor(() => expect(hostSearch).toHaveBeenCalledTimes(2));
		expect(search.page).toBeUndefined();
		answers[1].resolve(pageOf('Help!'));
		await refreshed;

		expect(hostSearch).toHaveBeenLastCalledWith('hel');
		expect(hostSearch).toHaveBeenCalledTimes(2);
		expect(search.page).toEqual(pageOf('Help!'));
	});

	it('says when a search failed, until one works again', async () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		const search = new SongSearch(hostSearch);
		const failing = search.refresh();
		answers[0].reject({ kind: 'db', message: 'disk error' });
		await failing;
		expect(search.failed).toBe(true);

		const working = search.refresh();
		answers[1].resolve(pageOf());
		await working;

		expect(search.failed).toBe(false);
	});
});
