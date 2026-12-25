import { flushSync } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { EncodersState } from './encoders-state.svelte';
import { fakeHost, savedEncoder } from './fake-host';
import type { SavedEncoder } from './types';

const TOO_MANY = 'Streamline runs at most 16 encoders. Stop one to start another.';

/** A reader, as a window is one: it follows the state, and keeps what it saw last. */
function reader(state: EncodersState) {
	const seen = { names: [] as string[], startError: undefined as string | undefined };
	const stop = $effect.root(() => {
		$effect(() => {
			seen.names = state.encoders.map((encoder) => encoder.name);
			seen.startError = state.startErrors.get('main');
		});
	});
	flushSync();
	return { seen, stop };
}

function deferred<Value>() {
	let resolve!: (value: Value) => void;
	const promise = new Promise<Value>((done) => (resolve = done));
	return { promise, resolve };
}

describe('EncodersState', () => {
	const stops: Array<() => void> = [];
	afterEach(() => {
		for (const stop of stops.splice(0)) stop();
	});

	function readers(state: EncodersState) {
		const made = [reader(state), reader(state)];
		stops.push(...made.map(({ stop }) => stop));
		return made.map(({ seen }) => seen);
	}

	it('has no encoders until the host has listed them', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);

		expect(state.encoders).toEqual([]);
		await state.reload();

		expect(state.encoders).toEqual([savedEncoder()]);
	});

	it('gives every reader the list when it arrives', async () => {
		const { host } = fakeHost([
			savedEncoder(),
			savedEncoder({ encoderId: 'second', name: 'Second' })
		]);
		const state = new EncodersState(host);
		const [first, second] = readers(state);

		await state.reload();
		flushSync();

		expect(first.names).toEqual(['Main stream', 'Second']);
		expect(second.names).toEqual(['Main stream', 'Second']);
	});

	it('keeps the list when the host cannot list, and says so in the console', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		host.list.mockRejectedValueOnce(new Error('the database is busy'));

		await state.reload();

		expect(state.encoders).toEqual([savedEncoder()]);
		expect(warn).toHaveBeenCalledOnce();
		warn.mockRestore();
	});

	it('does not let an older answer of the host replace a newer one', async () => {
		const { host } = fakeHost();
		const older = deferred<SavedEncoder[]>();
		const newer = deferred<SavedEncoder[]>();
		host.list.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise);
		const state = new EncodersState(host);

		const first = state.reload();
		const second = state.reload();
		newer.resolve([savedEncoder({ name: 'Newer' })]);
		await second;
		older.resolve([savedEncoder({ name: 'Older' })]);
		await first;

		expect(state.encoders.map((encoder) => encoder.name)).toEqual(['Newer']);
	});

	it('takes the answers as they come when they come in order', async () => {
		const { host } = fakeHost();
		const older = deferred<SavedEncoder[]>();
		const newer = deferred<SavedEncoder[]>();
		host.list.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise);
		const state = new EncodersState(host);

		const first = state.reload();
		const second = state.reload();
		older.resolve([savedEncoder({ name: 'Older' })]);
		await first;
		expect(state.encoders.map((encoder) => encoder.name)).toEqual(['Older']);
		newer.resolve([savedEncoder({ name: 'Newer' })]);
		await second;

		expect(state.encoders.map((encoder) => encoder.name)).toEqual(['Newer']);
	});

	it('starts an encoder by its id', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();

		await state.start(state.encoders[0]);

		expect(host.start).toHaveBeenCalledExactlyOnceWith('main', undefined);
	});

	it('reads the list again before it asks for a password, as the server may have changed', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		host.list.mockResolvedValueOnce([savedEncoder({ host: 'other.example' })]);
		host.start.mockRejectedValueOnce({ kind: 'noPassword' });

		await state.start(state.encoders[0]);

		expect(state.encoders[0].host).toBe('other.example');
	});

	it('gives every reader the reason a start failed, until the encoder starts again', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		const [first, second] = readers(state);
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });

		await state.start(state.encoders[0]);
		flushSync();
		expect(first.startError).toBe(TOO_MANY);
		expect(second.startError).toBe(TOO_MANY);
		const retry = state.start(state.encoders[0]);
		flushSync();

		expect(first.startError).toBeUndefined();
		expect(second.startError).toBeUndefined();
		await retry;
	});

	it('says that it needs a password, and not why a start failed, until it starts with one', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		host.start.mockRejectedValueOnce({ kind: 'noPassword' });
		const server = { host: 'radio.example', port: 8000, tls: false };
		const entered = { password: 'hackme', server, remember: false };

		expect(await state.start(state.encoders[0])).toBe(true);
		expect(state.awaitingPassword.has('main')).toBe(true);
		expect(state.startErrors.has('main')).toBe(false);
		expect(await state.start(state.encoders[0], entered)).toBe(false);

		expect(state.awaitingPassword.has('main')).toBe(false);
		expect(host.start).toHaveBeenLastCalledWith('main', entered);
	});

	it('still needs a password after a start that was stopped before it got one', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		host.start.mockRejectedValueOnce({ kind: 'noPassword' }).mockResolvedValueOnce(false);
		await state.start(state.encoders[0]);

		expect(await state.start(state.encoders[0])).toBe(false);

		expect(state.awaitingPassword.has('main')).toBe(true);
	});

	it('needs no password when the start failed for another reason', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });

		expect(await state.start(state.encoders[0])).toBe(false);
		expect(state.awaitingPassword.has('main')).toBe(false);
	});

	it('says only that the encoder did not start when the host gives no reason', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		host.start.mockRejectedValueOnce(new Error('ipc is gone'));

		await state.start(state.encoders[0]);

		expect(state.startErrors.get('main')).toBe("The encoder didn't start.");
	});

	it('clears the reason a start failed when the encoder is stopped', async () => {
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		const [first, second] = readers(state);
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });
		await state.start(state.encoders[0]);

		await state.stop('main');
		flushSync();

		expect(host.stop).toHaveBeenCalledExactlyOnceWith('main');
		expect(first.startError).toBeUndefined();
		expect(second.startError).toBeUndefined();
	});

	it('says in the console when the host cannot stop an encoder, and goes on', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		host.stop.mockRejectedValueOnce(new Error('not running'));

		await expect(state.stop('main')).resolves.toBeUndefined();

		expect(warn).toHaveBeenCalledOnce();
		warn.mockRestore();
	});

	it('deletes an encoder at the host and gives every reader the list without it', async () => {
		const saved = [savedEncoder(), savedEncoder({ encoderId: 'second', name: 'Second' })];
		const { host } = fakeHost(saved);
		const state = new EncodersState(host);
		await state.reload();
		const [first, second] = readers(state);
		host.list.mockResolvedValueOnce([saved[1]]);

		await state.remove('main');
		flushSync();

		expect(host.remove).toHaveBeenCalledExactlyOnceWith('main');
		expect(first.names).toEqual(['Second']);
		expect(second.names).toEqual(['Second']);
	});

	it('lists again after a delete the host refused, so nobody shows an encoder that is gone', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const { host } = fakeHost([savedEncoder()]);
		const state = new EncodersState(host);
		await state.reload();
		host.remove.mockRejectedValueOnce(new Error('disk full'));

		await state.remove('main');

		expect(host.list).toHaveBeenCalledTimes(2);
		expect(warn).toHaveBeenCalledOnce();
		warn.mockRestore();
	});
});
