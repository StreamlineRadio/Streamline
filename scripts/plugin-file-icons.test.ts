import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { it } from 'node:test';
import { ICONS_FOLDER, makeIcons } from './plugin-file-icons.ts';

const icons = (folder: string): string[] =>
	readdirSync(folder)
		.filter((name) => name.endsWith('.png'))
		.sort();

it('has the icons of plugin files that the drawings give', () => {
	const folder = mkdtempSync(path.join(tmpdir(), 'plugin-file-icons-'));
	try {
		makeIcons(folder);

		assert.deepEqual(icons(ICONS_FOLDER), icons(folder));
		for (const name of icons(folder)) {
			assert.deepEqual(
				readFileSync(path.join(ICONS_FOLDER, name)),
				readFileSync(path.join(folder, name)),
				`${name} is out of date: node scripts/plugin-file-icons.ts`
			);
		}
	} finally {
		rmSync(folder, { recursive: true });
	}
});
