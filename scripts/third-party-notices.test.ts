import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { type CargoMetadata, crateNotices } from './third-party-notices.ts';

let folder: string;

before(() => {
	folder = mkdtempSync(path.join(tmpdir(), 'notices-'));
	mkdirSync(path.join(folder, 'licenses'));
	writeFileSync(path.join(folder, 'licenses', 'MIT.txt'), 'The standard MIT text');
});
after(() => rmSync(folder, { recursive: true }));

interface Crate {
	license?: string;
	files?: Record<string, string>;
	needs?: { name: string; kind?: string; target?: string }[];
}

/** What `cargo metadata` says about crates with these files. `app` is ours, so it has no source. */
const metadata = (crates: Record<string, Crate>): CargoMetadata => {
	for (const [name, { files = {} }] of Object.entries(crates)) {
		for (const [file, text] of Object.entries(files)) {
			mkdirSync(path.dirname(path.join(folder, name, file)), { recursive: true });
			writeFileSync(path.join(folder, name, file), text);
		}
		mkdirSync(path.join(folder, name), { recursive: true });
	}
	return {
		packages: Object.entries(crates).map(([name, { license = 'MIT' }]) => ({
			id: name,
			name,
			version: '1.0.0',
			license,
			authors: [`The maker of ${name}`],
			repository: `https://example.com/${name}`,
			manifest_path: path.join(folder, name, 'Cargo.toml'),
			source: name === 'app' ? null : 'registry'
		})),
		resolve: {
			nodes: Object.entries(crates).map(([name, { needs = [] }]) => ({
				id: name,
				deps: needs.map(({ name: needed, kind = null, target = null }) => ({
					pkg: needed,
					dep_kinds: [{ kind, target }]
				}))
			}))
		}
	};
};

const notices = (crates: Record<string, Crate>) =>
	crateNotices(metadata(crates), 'app', path.join(folder, 'licenses'));

describe('the notices of the crates', () => {
	it('have every crate that is in the app, with its license files, and not the app', () => {
		const text = notices({
			app: { needs: [{ name: 'direct' }] },
			direct: {
				license: 'ISC AND BSD-3-Clause',
				files: { 'LICENSE-ISC': 'Text of direct', 'vendored/COPYING': 'Text of the C library' },
				needs: [{ name: 'deep' }]
			},
			deep: { files: { 'license.md': 'Text of deep' } }
		});

		assert.match(text, /^direct 1\.0\.0, ISC AND BSD-3-Clause, https:\/\/example\.com\/direct$/m);
		assert.match(text, /^deep 1\.0\.0, MIT, /m);
		assert.doesNotMatch(text, /^app /m);
		for (const own of ['Text of direct', 'Text of the C library', 'Text of deep']) {
			assert.ok(text.includes(own), own);
		}
	});

	it('leave out what only builds the app, or is only in a debug build', () => {
		const text = notices({
			app: {
				needs: [
					{ name: 'builder', kind: 'build' },
					{ name: 'tester', kind: 'dev' },
					{ name: 'debugger', target: 'cfg(debug_assertions)' }
				]
			},
			builder: { files: { LICENSE: 'a' } },
			tester: { files: { LICENSE: 'b' } },
			debugger: { files: { LICENSE: 'c' } }
		});

		assert.doesNotMatch(text, /builder|tester|debugger/);
	});

	it('have a text once, with the crates that come with it', () => {
		const text = notices({
			app: { needs: [{ name: 'one' }, { name: 'two' }] },
			one: { files: { LICENSE: 'The same text\n' } },
			two: { files: { LICENSE: 'The same text\r\n' } }
		});

		assert.equal(text.split('The same text').length, 2);
		assert.match(text, /^one 1\.0\.0, two 1\.0\.0$/m);
	});

	it('do not take code for a license', () => {
		const text = notices({
			app: { needs: [{ name: 'parser' }] },
			parser: { files: { LICENSE: 'Text', 'src/license.rs': 'pub struct License;' } }
		});

		assert.ok(!text.includes('pub struct License;'));
	});

	it('name the makers and the standard text for a crate without a license file', () => {
		const text = notices({
			app: { needs: [{ name: 'bare' }] },
			bare: { license: 'Unknown-1.0 OR MIT' }
		});

		assert.match(text, /^bare 1\.0\.0, by The maker of bare: licenses\/MIT\.txt$/m);
	});

	it('have the texts of files such as LICENSE_MIT', () => {
		const text = notices({
			app: { needs: [{ name: 'plugin' }] },
			plugin: { files: { LICENSE_MIT: 'Text of MIT', 'LICENSE_APACHE-2.0': 'Text of Apache' } }
		});

		assert.ok(text.includes('Text of MIT') && text.includes('Text of Apache'));
		assert.doesNotMatch(text, /licenses\/MIT\.txt/);
	});

	it('do not take the summary of an .spdx file for a license', () => {
		const text = notices({
			app: { needs: [{ name: 'summary' }] },
			summary: { files: { 'LICENSE.spdx': 'SPDXVersion: SPDX-2.1' } }
		});

		assert.ok(!text.includes('SPDXVersion'));
		assert.match(text, /^summary 1\.0\.0, .*: licenses\/MIT\.txt$/m);
	});

	it('add the standard text for a crate that only names its makers, or has the license of another', () => {
		for (const file of ['AUTHORS', 'NOTICE', 'COPYRIGHT', 'vendored/LICENSE']) {
			const text = notices({
				app: { needs: [{ name: 'named' }] },
				named: { files: { [file]: `Text of ${file}` } }
			});
			rmSync(path.join(folder, 'named'), { recursive: true });

			assert.ok(text.includes(`Text of ${file}`), file);
			assert.match(text, /^named 1\.0\.0, .*: licenses\/MIT\.txt$/m, file);
		}
	});

	it('fail for a crate without any text', () => {
		for (const license of ['Unknown-1.0', 'MIT AND Unknown-1.0']) {
			const crates = { app: { needs: [{ name: 'bare' }] }, bare: { license } };
			assert.throws(() => notices(crates), /bare 1\.0\.0 has no license text/);
		}
	});
});
