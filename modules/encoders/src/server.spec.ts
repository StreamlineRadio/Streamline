import { describe, expect, it } from 'vitest';
import { isSameServer, serverText, takesPasswordOf } from './server';

const server = { host: 'radio.example', port: 8000, tls: false };

describe('isSameServer', () => {
	it('takes the host in any case', () => {
		expect(isSameServer(server, { ...server, host: 'Radio.Example' })).toBe(true);
	});

	it.each([{ host: 'other.example' }, { port: 8001 }, { tls: true }])(
		'is another server with %o',
		(change) => {
			expect(isSameServer(server, { ...server, ...change })).toBe(false);
			expect(isSameServer({ ...server, ...change }, server)).toBe(false);
		}
	);
});

describe('takesPasswordOf', () => {
	it('takes the password of the same server, with the host in any case', () => {
		expect(takesPasswordOf(server, server)).toBe(true);
		expect(takesPasswordOf({ ...server, host: 'Radio.Example' }, server)).toBe(true);
	});

	it('takes it once TLS is turned on, and not once TLS is turned off', () => {
		expect(takesPasswordOf({ ...server, tls: true }, server)).toBe(true);
		expect(takesPasswordOf(server, { ...server, tls: true })).toBe(false);
	});

	it.each([{ host: 'other.example' }, { port: 8001 }])(
		'does not take the password of another server with %o, whatever its TLS',
		(change) => {
			for (const [tls, savedForTls] of [
				[false, false],
				[true, false],
				[true, true],
				[false, true]
			]) {
				expect(
					takesPasswordOf({ ...server, ...change, tls }, { ...server, tls: savedForTls })
				).toBe(false);
			}
		}
	);
});

describe('serverText', () => {
	it('says where a password goes, and whether over TLS', () => {
		expect(serverText(server)).toBe('http://radio.example:8000');
		expect(serverText({ ...server, port: 8443, tls: true })).toBe('https://radio.example:8443');
		expect(serverText({ ...server, host: '::1' })).toBe('http://[::1]:8000');
	});
});
