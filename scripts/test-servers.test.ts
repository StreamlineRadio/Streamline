import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { envFileContents, freePort, parseEnvFile, projectName } from './test-servers.ts';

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

describe('env file', () => {
	it('round-trips the project and the Icecast details', () => {
		const text = envFileContents('streamline-test-0123abcd', 41234);
		assert.deepEqual(parseEnvFile(text), {
			COMPOSE_PROJECT_NAME: 'streamline-test-0123abcd',
			ICECAST_PORT: '41234',
			ICECAST_SOURCE_PASSWORD: 'hackme',
			ICECAST_URL: 'http://127.0.0.1:41234'
		});
	});

	it('ignores blank lines and comments', () => {
		assert.deepEqual(parseEnvFile('# note\n\nA=1\n'), { A: '1' });
	});
});
