import { describe, expect, it, vi } from 'vitest';
import { ImportTracker } from './import-tracker';
import type { ImportProgress } from './types';

const progress = (id: number, extra: Partial<ImportProgress> = {}): ImportProgress => ({
	id,
	state: 'adding',
	total: 10,
	done: 0,
	alreadyThere: 0,
	unreadable: [],
	...extra
});

describe('ImportTracker', () => {
	it('says an add is finished when it is gone, with what it last said', () => {
		const onFinished = vi.fn();
		const tracker = new ImportTracker(onFinished, vi.fn());

		tracker.update([progress(1, { total: null, state: 'waiting' })]);
		tracker.update([progress(1, { total: 12, done: 5, alreadyThere: 3 })]);
		tracker.update([]);

		expect(onFinished).toHaveBeenCalledExactlyOnceWith({ total: 12, alreadyThere: 3 });
	});

	it('reports an add that only showed up once', () => {
		const onFinished = vi.fn();
		const tracker = new ImportTracker(onFinished, vi.fn());

		tracker.update([progress(1, { alreadyThere: 2 })]);
		tracker.update([]);

		expect(onFinished).toHaveBeenCalledExactlyOnceWith({ total: 10, alreadyThere: 2 });
	});

	it('says nothing while an add is there, also when it changes', () => {
		const onFinished = vi.fn();
		const tracker = new ImportTracker(onFinished, vi.fn());

		tracker.update([progress(1)]);
		tracker.update([progress(1, { done: 4 })]);
		tracker.update([progress(1, { state: 'diskMissing' }), progress(2, { state: 'waiting' })]);

		expect(onFinished).not.toHaveBeenCalled();
	});

	it('says nothing about an add that the user stopped', () => {
		const onFinished = vi.fn();
		const tracker = new ImportTracker(onFinished, vi.fn());
		tracker.update([progress(1), progress(2)]);

		tracker.stopped(1);
		tracker.update([progress(2)]);

		expect(onFinished).not.toHaveBeenCalled();
		tracker.update([]);
		expect(onFinished).toHaveBeenCalledExactlyOnceWith({ total: 10, alreadyThere: 0 });
	});

	it('reports an add after all when the host did not stop it', () => {
		const onFinished = vi.fn();
		const tracker = new ImportTracker(onFinished, vi.fn());
		tracker.update([progress(1, { alreadyThere: 4 })]);

		tracker.stopped(1);
		tracker.notStopped(1);
		tracker.update([]);

		expect(onFinished).toHaveBeenCalledExactlyOnceWith({ total: 10, alreadyThere: 4 });
	});

	it('has no total for an add that went before its files were counted', () => {
		const onFinished = vi.fn();
		const tracker = new ImportTracker(onFinished, vi.fn());

		tracker.update([progress(1, { total: null, state: 'waiting' })]);
		tracker.update([]);

		expect(onFinished).toHaveBeenCalledExactlyOnceWith({ total: null, alreadyThere: 0 });
	});

	it('reports each add that is gone', () => {
		const onFinished = vi.fn();
		const tracker = new ImportTracker(onFinished, vi.fn());
		tracker.update([progress(1, { alreadyThere: 1 }), progress(2, { alreadyThere: 2 })]);

		tracker.update([]);

		expect(onFinished.mock.calls.map(([finished]) => finished.alreadyThere)).toEqual([1, 2]);
	});

	it('names the folders an add could not read once, as soon as the add says so', () => {
		const onUnreadable = vi.fn();
		const tracker = new ImportTracker(vi.fn(), onUnreadable);

		tracker.update([progress(1, { total: null, state: 'waiting' })]);
		expect(onUnreadable).not.toHaveBeenCalled();
		tracker.update([progress(1, { unreadable: ['/music/a', '/music/b'] })]);
		tracker.update([progress(1, { done: 4, unreadable: ['/music/a', '/music/b'] })]);

		expect(onUnreadable).toHaveBeenCalledExactlyOnceWith(['/music/a', '/music/b']);
	});

	it('names the folders of each add on its own, and of an add that shows up with them', () => {
		const onUnreadable = vi.fn();
		const tracker = new ImportTracker(vi.fn(), onUnreadable);

		tracker.update([progress(1, { unreadable: ['/music/a'] })]);
		tracker.update([
			progress(1, { unreadable: ['/music/a'] }),
			progress(2, { unreadable: ['/b'] })
		]);
		tracker.update([progress(2, { unreadable: ['/b'] })]);

		expect(onUnreadable.mock.calls).toEqual([[['/music/a']], [['/b']]]);
	});

	it('names the folders of an add that the user stopped, as it said so before', () => {
		const onUnreadable = vi.fn();
		const tracker = new ImportTracker(vi.fn(), onUnreadable);
		tracker.update([progress(1, { unreadable: ['/music/a'] })]);

		tracker.stopped(1);
		tracker.update([]);

		expect(onUnreadable).toHaveBeenCalledExactlyOnceWith(['/music/a']);
	});
});
