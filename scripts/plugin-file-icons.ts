// Makes the icons of a `.slplugin` file from the drawings next to them, with the tool that also makes
// the icons of the app. Run it after you change a drawing: node scripts/plugin-file-icons.ts
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const ICONS_FOLDER = path.resolve(
	import.meta.dirname,
	'../apps/desktop/src-tauri/icons/plugin-file'
);

/** The sizes that each drawing is for. The small ones have simpler drawings of their own. */
const DRAWINGS = {
	'plugin-file-16.svg': [16],
	'plugin-file-22.svg': [22],
	'plugin-file-24.svg': [24],
	'plugin-file-32.svg': [32],
	'plugin-file-48.svg': [48],
	'plugin-file.svg': [64, 96, 128, 256, 512]
};

export const makeIcons = (outputFolder: string): void => {
	const tauri = createRequire(import.meta.url).resolve('@tauri-apps/cli/tauri.js');
	const scratch = mkdtempSync(path.join(tmpdir(), 'plugin-file-icons-'));
	try {
		for (const [drawing, sizes] of Object.entries(DRAWINGS)) {
			const source = path.join(ICONS_FOLDER, drawing);
			execFileSync(
				process.execPath,
				[tauri, 'icon', source, '--png', sizes.join(), '--output', scratch],
				{ stdio: 'pipe' }
			);
			for (const size of sizes) {
				copyFileSync(
					path.join(scratch, `${size}x${size}.png`),
					path.join(outputFolder, `${size}.png`)
				);
			}
		}
	} finally {
		rmSync(scratch, { recursive: true });
	}
};

if (import.meta.url === pathToFileURL(process.argv[1]).href) makeIcons(ICONS_FOLDER);
