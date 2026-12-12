import { setTimeout as sleep } from 'node:timers/promises';

const POLL_INTERVAL_MS = 50;

export const waitUntil = async <T>(
	description: string,
	probe: () => Promise<T | false | null | undefined>,
	timeoutMs = 10_000
): Promise<T> => {
	const deadline = Date.now() + timeoutMs;
	let lastError: unknown;
	for (;;) {
		try {
			const found = await probe();
			if (found) return found;
			lastError = undefined;
		} catch (err) {
			lastError = err;
		}
		if (Date.now() >= deadline) {
			throw new Error(`timed out after ${timeoutMs} ms waiting for ${description}`, {
				cause: lastError
			});
		}
		await sleep(POLL_INTERVAL_MS);
	}
};
