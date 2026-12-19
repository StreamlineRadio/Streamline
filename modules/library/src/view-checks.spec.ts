import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RETRY_MS, SETTLE_MS, ViewChecks } from './view-checks';

describe('ViewChecks', () => {
	beforeEach(() => {
		vi.useFakeTimers();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('checks the songs in view once the rows hold still', async () => {
		const check = vi.fn(async () => null);
		const checks = new ViewChecks(check);

		checks.show(['a', 'b']);
		checks.show(['b', 'c']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS - 1);
		expect(check).not.toHaveBeenCalled();

		await vi.advanceTimersByTimeAsync(1);
		expect(check).toHaveBeenCalledExactlyOnceWith(['b', 'c']);
	});

	it('checks again when other songs come into view, and not when the same ones show again', async () => {
		const check = vi.fn(async () => null);
		const checks = new ViewChecks(check);

		checks.show(['a', 'b']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS);
		checks.show(['a', 'b']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS);
		expect(check).toHaveBeenCalledTimes(1);

		checks.show(['c']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS);
		checks.show(['a', 'b']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS);
		expect(check.mock.calls).toEqual([[['a', 'b']], [['c']], [['a', 'b']]]);
	});

	it('asks nothing while no song is in view', async () => {
		const check = vi.fn(async () => null);
		const checks = new ViewChecks(check);

		checks.show([]);
		await vi.advanceTimersByTimeAsync(SETTLE_MS);

		expect(check).not.toHaveBeenCalled();
	});

	it('asks again a while later when the host has no room, for the songs in view by then', async () => {
		const check = vi
			.fn<(songIds: string[]) => Promise<unknown>>()
			.mockRejectedValueOnce({ kind: 'busy' })
			.mockResolvedValue(null);
		const checks = new ViewChecks(check);

		checks.show(['a']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS);
		expect(check).toHaveBeenCalledTimes(1);

		await vi.advanceTimersByTimeAsync(RETRY_MS - 1);
		expect(check).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(1);
		expect(check).toHaveBeenLastCalledWith(['a']);

		await vi.advanceTimersByTimeAsync(RETRY_MS * 3);
		expect(check).toHaveBeenCalledTimes(2);
	});

	it('does not put off a scroll that came while the host had no room', async () => {
		let refuse: (err: unknown) => void = () => {};
		const check = vi
			.fn<(songIds: string[]) => Promise<unknown>>()
			.mockImplementationOnce(() => new Promise((_, reject) => (refuse = reject)))
			.mockResolvedValue(null);
		const checks = new ViewChecks(check);
		checks.show(['a']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS);

		checks.show(['b']);
		refuse({ kind: 'busy' });
		await vi.advanceTimersByTimeAsync(SETTLE_MS);

		expect(check).toHaveBeenLastCalledWith(['b']);
	});

	it('gives up on another failure, and stops when told to', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const check = vi
			.fn<(songIds: string[]) => Promise<unknown>>()
			.mockRejectedValueOnce({ kind: 'db', message: 'gone' })
			.mockResolvedValue(null);
		const checks = new ViewChecks(check);

		checks.show(['a']);
		await vi.advanceTimersByTimeAsync(SETTLE_MS + RETRY_MS);
		expect(check).toHaveBeenCalledTimes(1);
		expect(warn).toHaveBeenCalled();

		checks.show(['b']);
		checks.stop();
		await vi.advanceTimersByTimeAsync(SETTLE_MS);
		expect(check).toHaveBeenCalledTimes(1);
	});
});
