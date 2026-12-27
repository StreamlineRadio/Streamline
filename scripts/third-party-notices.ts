import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

/**
 * Writes the notices of the crates and the npm packages that are in the Linux app, for
 * `tools/appimage/pack.sh`. It runs after the build, because Vite says which packages it bundled.
 */

const TARGET = 'x86_64-unknown-linux-gnu';
const LICENSE_FILE = /^(licen[cs]es?|copying|copyright|notice|unlicense|authors)\b/i;
const CODE_FILE = /\.(c|cc|css|go|h|html|js|json|pl|py|rs|sh|toml|ts|yml)$/i;
/** These two leave code of theirs in the UI, but not as a module that Vite sees. */
const CODE_GENERATORS = ['tailwindcss', '@inlang/paraglide-js'];
const LINE = '-'.repeat(80);

const repoRoot = path.resolve(import.meta.dirname, '..');
const uiFolder = path.join(repoRoot, 'apps', 'desktop', 'ui');

interface Crate {
	id: string;
	name: string;
	version: string;
	license: string | null;
	authors: string[];
	repository: string | null;
	manifest_path: string;
	/** `null` for our own crates. */
	source: string | null;
}

/** The part of `cargo metadata` that this needs. */
export interface CargoMetadata {
	packages: Crate[];
	resolve: {
		nodes: {
			id: string;
			deps: { pkg: string; dep_kinds: { kind: string | null; target: string | null }[] }[];
		}[];
	};
}

const nameOf = (crate: Crate): string => `${crate.name} ${crate.version}`;

const cratesIn = ({ packages, resolve }: CargoMetadata, app: string): Crate[] => {
	const nodes = new Map(resolve.nodes.map((node) => [node.id, node]));
	const ids = new Set(packages.filter(({ name }) => name === app).map(({ id }) => id));
	// A set gives what is added during the loop too.
	for (const id of ids) {
		for (const { pkg, dep_kinds } of nodes.get(id)?.deps ?? []) {
			const isInRelease = dep_kinds.some(
				({ kind, target }) => kind === null && target !== 'cfg(debug_assertions)'
			);
			if (isInRelease) ids.add(pkg);
		}
	}
	return packages
		.filter(({ id, source }) => ids.has(id) && source !== null)
		.sort((one, other) => nameOf(one).localeCompare(nameOf(other), 'en'));
};

/** Also the ones deeper down, which are of the C libraries that a crate brings. */
const licenseTexts = (crate: Crate): string[] =>
	readdirSync(path.dirname(crate.manifest_path), { recursive: true, withFileTypes: true })
		.filter((file) => file.isFile() && LICENSE_FILE.test(file.name) && !CODE_FILE.test(file.name))
		.map((file) => readFileSync(path.join(file.parentPath, file.name), 'utf8'))
		.map((text) => text.replaceAll('\r\n', '\n').trim());

/** The files with the standard texts of one of the licenses that the crate lets us choose from. */
const standardTexts = (crate: Crate, folder: string): string[] => {
	const choices = (crate.license ?? '')
		.replaceAll(/[()]/g, '')
		.split(/ OR |\//)
		.map((choice) => choice.split(/ AND | WITH /).map((license) => `${license.trim()}.txt`));
	const found = choices.find((files) => files.every((file) => existsSync(path.join(folder, file))));
	if (!found) {
		throw new Error(
			`${nameOf(crate)} has no license text, and there is no standard text for "${crate.license}"`
		);
	}
	return found;
};

/** `standardFolder` has the texts for the crates without a license file, such as `MIT.txt`. */
export const crateNotices = (
	metadata: CargoMetadata,
	app: string,
	standardFolder: string
): string => {
	const crates = cratesIn(metadata, app);
	const cratesByText = new Map<string, string[]>();
	const withoutText: string[] = [];
	for (const crate of crates) {
		const texts = new Set(licenseTexts(crate));
		for (const text of texts) {
			cratesByText.set(text, [...(cratesByText.get(text) ?? []), nameOf(crate)]);
		}
		if (texts.size === 0) {
			const files = standardTexts(crate, standardFolder).map((file) => `licenses/${file}`);
			const makers = crate.authors.join(', ') || 'its contributors';
			withoutText.push(`${nameOf(crate)}, by ${makers}: ${files.join(', ')}`);
		}
	}
	return [
		'The Rust libraries in Streamline.',
		crates
			.map((crate) => [nameOf(crate), crate.license, crate.repository].filter(Boolean).join(', '))
			.join('\n'),
		'These come without a license file. The standard text of their license is in the file behind them.',
		withoutText.join('\n'),
		...[...cratesByText].map(([text, names]) => `${LINE}\n${names.join(', ')}\n${LINE}\n\n${text}`)
	].join('\n\n');
};

const npmNotices = (): string => {
	const bundled = readFileSync(path.join(uiFolder, 'dist', '.vite', 'license.md'), 'utf8').trim();
	const generators = CODE_GENERATORS.map((name) => {
		const folder = path.join(uiFolder, 'node_modules', name);
		const { version, license } = JSON.parse(
			readFileSync(path.join(folder, 'package.json'), 'utf8')
		) as { version: string; license: string };
		const text = readFileSync(path.join(folder, 'LICENSE'), 'utf8').trim();
		return `## ${name} - ${version} (${license})\n\n${text}`;
	});
	return [bundled, ...generators].join('\n\n');
};

const main = (folder: string | undefined) => {
	if (!folder) {
		console.error('Usage: node scripts/third-party-notices.ts <folder with licenses/ in it>');
		process.exit(2);
	}
	const metadata = execFileSync(
		'cargo',
		['metadata', '--format-version=1', '--locked', `--filter-platform=${TARGET}`],
		{ cwd: repoRoot, encoding: 'utf8', maxBuffer: 1024 ** 3, stdio: ['ignore', 'pipe', 'inherit'] }
	);
	const crates = crateNotices(
		JSON.parse(metadata) as CargoMetadata,
		'streamline',
		path.join(folder, 'licenses')
	);
	writeFileSync(path.join(folder, 'rust-crates.txt'), `${crates}\n`);
	writeFileSync(path.join(folder, 'npm-packages.md'), `${npmNotices()}\n`);
};

if (import.meta.url === pathToFileURL(process.argv[1]).href) main(process.argv[2]);
