import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import {
	choosePorts,
	envFileContents,
	freePort,
	freePortPair,
	parseEnvFile,
	projectName
} from './test-servers.ts';

describe('projectName', () => {
	it('is streamline-test- plus 8 hex characters of the checkout path', () => {
		assert.match(projectName('/work/streamline'), /^streamline-test-[0-9a-f]{8}$/);
	});

	it('is stable for one checkout and differs between checkouts', () => {
		assert.equal(projectName('/work/a'), projectName('/work/a'));
		assert.notEqual(projectName('/work/a'), projectName('/work/b'));
	});
});

describe('freePort', () => {
	it('skips the ports of the root compose file', async () => {
		const offered = [8000, 9000, 9001, 41234];
		const port = await freePort(async () => offered.shift() as number);
		assert.equal(port, 41234);
	});
});

describe('freePortPair', () => {
	it('skips a pair with a port of the root compose file', async () => {
		const offered = [7999, 8000, 8999, 9000, 9001, 41234];
		const port = await freePortPair(
			async () => offered.shift() as number,
			async () => true
		);
		assert.equal(port, 41234);
	});

	it('skips a pair whose second port is taken or does not exist', async () => {
		const offered = [41234, 65535, 51234];
		const port = await freePortPair(
			async () => offered.shift() as number,
			async (candidate) => candidate !== 41235
		);
		assert.equal(port, 51234);
	});

	it('finds a pair on this machine', async () => {
		assert.ok((await freePortPair()) > 0);
	});
});

describe('choosePorts', () => {
	it('keeps the ports of the servers that run', async () => {
		const known = { icecast: 41234, shoutcast: 51234 };
		assert.deepEqual(await choosePorts(['icecast', 'shoutcast'], known), known);
	});

	it('gives a server that does not run a new port', async () => {
		const ports = await choosePorts(['icecast'], { icecast: 41234, shoutcast: 1 });
		assert.equal(ports.icecast, 41234);
		assert.ok(ports.shoutcast > 1);
	});

	it('gives a server that runs a new port when the env file is gone', async () => {
		const ports = await choosePorts(['icecast', 'shoutcast'], { icecast: 0, shoutcast: 0 });
		assert.ok(ports.icecast > 0);
		assert.ok(ports.shoutcast > 0);
	});
});

describe('env file', () => {
	it('round-trips the project and the details of both servers', () => {
		const text = envFileContents('streamline-test-0123abcd', { icecast: 41234, shoutcast: 51234 });
		assert.deepEqual(parseEnvFile(text), {
			COMPOSE_PROJECT_NAME: 'streamline-test-0123abcd',
			ICECAST_PORT: '41234',
			ICECAST_SOURCE_PASSWORD: 'hackme',
			ICECAST_URL: 'http://127.0.0.1:41234',
			SHOUTCAST_PORT: '51234',
			SHOUTCAST_SOURCE_PORT: '51235',
			SHOUTCAST_PASSWORD: 'hackme',
			SHOUTCAST_ADMIN_PASSWORD: 'hackmeadmin',
			SHOUTCAST_URL: 'http://127.0.0.1:51234'
		});
	});

	it('ignores blank lines and comments', () => {
		assert.deepEqual(parseEnvFile('# note\n\nA=1\n'), { A: '1' });
	});
});

describe('test-servers.ts', () => {
	it('also runs through a link', () => {
		const folder = mkdtempSync(path.join(tmpdir(), 'test-servers-'));
		try {
			const link = path.join(folder, 'link');
			symlinkSync(import.meta.dirname, link, 'junction');
			const { status, stderr } = spawnSync(process.execPath, [path.join(link, 'test-servers.ts')], {
				encoding: 'utf8'
			});
			assert.match(stderr, /^Usage:/);
			assert.equal(status, 2);
		} finally {
			rmSync(folder, { recursive: true });
		}
	});
});
