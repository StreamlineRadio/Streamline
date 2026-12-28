import { describe, expect, it } from 'vitest';
import { readRequest, writeRequest, type PageRequest } from './port-messages';

const MEBIBYTE = 1 << 20;

const rpc = (payload: unknown): PageRequest => ({
	id: 1,
	kind: 'rpc',
	instanceId: 'deck-a',
	interface: 'streamline:deck@1',
	command: 'play',
	payload
});

describe('the requests of a page', () => {
	it.each<PageRequest>([
		rpc({ seconds: 3 }),
		{ id: 2, kind: 'coverArt', songId: 'song', size: 256 },
		{ id: 3, kind: 'subscribe', interfaces: ['streamline:deck@1'] },
		{ id: 3, kind: 'acknowledge' },
		{ id: 3, kind: 'unsubscribe' },
		{ id: 4, kind: 'showToast', toast: { kind: 'error', text: 'No.', lasting: true } },
		{ id: 4, kind: 'closeToast' }
	])('come out as they went in: $kind', (request) => {
		expect(readRequest(writeRequest(request))).toEqual(request);
	});

	it('fit a payload of 1 MiB, and nothing much longer', () => {
		const largest = rpc('x'.repeat(MEBIBYTE - 2));
		expect(readRequest(writeRequest(largest))).toEqual(largest);

		const tooLarge = rpc('x'.repeat(MEBIBYTE + 4096));
		expect(writeRequest(tooLarge)).toBeUndefined();
		expect(readRequest(JSON.stringify(tooLarge))).toBeUndefined();
	});

	it.each([
		{ ...rpc({}), instanceId: undefined },
		{ id: 1, kind: 'coverArt', songId: 'song', size: 1024 },
		{ id: 1, kind: 'coverArt', songId: 7, size: 64 },
		{ id: 1, kind: 'subscribe', interfaces: 'streamline:deck@1' },
		{ id: 1, kind: 'subscribe', interfaces: [7] },
		{ id: 1, kind: 'showToast', toast: { kind: 'fatal', text: 'No.' } },
		{ id: 1, kind: 'showToast', toast: { kind: 'info', text: { html: '' } } },
		{ id: 1, kind: 'showToast' },
		{ id: 1, kind: 'reboot' },
		{ id: 'one', kind: 'acknowledge' },
		null
	])('with something else in them are neither sent nor read: %j', (request) => {
		expect(() => writeRequest(request as PageRequest)).toThrow(TypeError);
		expect(readRequest(JSON.stringify(request))).toBeUndefined();
	});

	it('are text, and no other data', () => {
		expect(readRequest(rpc({}))).toBeUndefined();
		expect(readRequest('{')).toBeUndefined();
	});
});
