import { describe, expect, it } from 'vitest';
import { isSameServer, serverText } from './server';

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

describe('serverText', () => {
	it('says where a password goes, and whether over TLS', () => {
		expect(serverText(server)).toBe('http://radio.example:8000');
		expect(serverText({ ...server, port: 8443, tls: true })).toBe('https://radio.example:8443');
		expect(serverText({ ...server, host: '::1' })).toBe('http://[::1]:8000');
	});
});
