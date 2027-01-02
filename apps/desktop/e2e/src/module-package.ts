import { readdirSync, readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import path from 'node:path';
import { crc32 } from 'node:zlib';
import { repoRoot, targetDir } from './app.ts';

const LOCAL_FILE = 0x04034b50;
const DIRECTORY_ENTRY = 0x02014b50;
const END_OF_DIRECTORY = 0x06054b50;
const VERSION = 20;
/** The first day a zip can have, 1 January 1980. */
const DATE = 0x21;

/** The smallest logic there is: a WebAssembly component with nothing in it, which starts and runs. */
const EMPTY_COMPONENT = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]);

/** For the manifest of a module: a setting of each kind. */
export const SETTINGS_OF_EVERY_KIND = `
[[settings]]
key = "switch"
label = { en = "A switch", nl = "Een schakelaar" }
type = "switch"
default = false

[[settings]]
key = "number"
label = { en = "A number", nl = "Een getal" }
type = "number"
minimum = 0
maximum = 60
step = 0.5
unit = { en = "seconds", nl = "seconden" }
default = 10

[[settings]]
key = "choice"
label = { en = "A choice", nl = "Een keuze" }
type = "choice"
choices = [
	{ value = "first", label = { en = "The first", nl = "De eerste" } },
	{ value = "second", label = { en = "The second", nl = "De tweede" } },
]
default = "first"

[[settings]]
key = "text"
label = { en = "A text", nl = "Een tekst" }
type = "text"
maxLength = 20
default = "Hello"
`;

/**
 * A `.slplugin` of a module with a window: a zip that stores the files as they are. The module may
 * control the instances of the interfaces in `controls`, and read those in `reads`. It brings those
 * in `brings`, by their name and with their description, which can't have commands because the logic
 * has none. With `isSingleton` one instance is behind all its windows. `settings` goes into the
 * manifest as it is.
 */
export const packModule = (
	moduleId: string,
	ui: Record<string, string>,
	{
		controls = [],
		reads = [],
		brings = {},
		isSingleton = false,
		settings = '',
		titles = '',
		name = 'E2E',
		version = '1.0.0',
		author = 'E2E'
	}: {
		controls?: string[];
		reads?: string[];
		brings?: Record<string, string>;
		isSingleton?: boolean;
		settings?: string;
		/** Goes into the `[ui]` of the manifest as it is. */
		titles?: string;
		name?: string;
		version?: string;
		author?: string;
	} = {}
): Buffer => {
	const requiring = (interfaces: string[], access: 'control' | 'read') =>
		interfaces.map(
			(name) => `
[[requires]]
interface = "${name}"
access = "${access}"
`
		);
	const requires = [...requiring(controls, 'control'), ...requiring(reads, 'read')];
	const manifest = `id = "${moduleId}"
name = "${name}"
version = "${version}"
author = "${author}"
hostApi = "^1.0.0"
kind = "window"
singleton = ${isSingleton}
implements = ${JSON.stringify(Object.keys(brings))}

[ui]
${titles}
defaultSize = { width = 480, height = 320 }
${requires.join('')}${settings}`;
	return pack({
		'manifest.toml': manifest,
		'logic.wasm': EMPTY_COMPONENT,
		...inUi(ui),
		...Object.fromEntries(
			Object.values(brings).map((text, index) => [`interfaces/${index}.wit`, text])
		)
	});
};

/**
 * A `.slplugin` of a module with the logic of `dev/test-module/background`. Its command `act` of
 * `test:background@1` does whatever a test asks, such as show a message. The id has to start with
 * `test.`, because the interface is from there. The module only has a window when it gets a page for
 * one, `index.js`. `settings` goes into the manifest as it is, and `titles` does in its `[ui]`.
 */
export const packBackgroundModule = (
	moduleId: string,
	name: string,
	ui: Record<string, string> = {},
	{
		isSingleton = false,
		settings = '',
		titles = '',
		version = '1.0.0'
	}: { isSingleton?: boolean; settings?: string; titles?: string; version?: string } = {}
): Buffer => {
	const hasWindow = 'index.js' in ui;
	const source = new URL('../../../../dev/test-module/background/', import.meta.url);
	return pack({
		'manifest.toml': `id = "${moduleId}"
name = "${name}"
version = "${version}"
author = "E2E"
hostApi = "^1.1.0"
kind = "${hasWindow ? 'window' : 'headless'}"
singleton = ${isSingleton}
implements = ["test:background@1"]
${hasWindow ? `[ui]\n${titles}\ndefaultSize = { width = 480, height = 320 }` : ''}
${settings}`,
		'logic.wasm': readFileSync(
			path.join(targetDir, 'wasm32-wasip2/release/streamline_test_background.wasm')
		),
		'interfaces/background.wit': readFileSync(new URL('wit/background.wit', source)),
		...inUi(ui)
	});
};

/**
 * A `.slplugin` of a module without a window that does nothing. That of `packBackgroundModule` can take
 * more than ten seconds to compile on a busy computer, and runs only after that. This one doesn't.
 */
export const packIdleModule = (moduleId: string, name: string): Buffer =>
	pack({
		'manifest.toml': `id = "${moduleId}"
name = "${name}"
version = "1.0.0"
author = "E2E"
hostApi = "^1.0.0"
kind = "headless"
`,
		'logic.wasm': EMPTY_COMPONENT
	});

/**
 * The `.slplugin` of an example of the SDK for UIs, as `pnpm build-examples` made its `ui/dist/`.
 * It can get another id, and leave out one of its files.
 */
export const packExample = (
	name: string,
	{ moduleId, without }: { moduleId?: string; without?: string } = {}
): Buffer => {
	const example = path.join(repoRoot, 'sdk/examples', name);
	const built = path.join(example, 'ui/dist');
	const names = readdirSync(built, { recursive: true, withFileTypes: true })
		.filter((entry) => entry.isFile())
		.map((entry) => path.relative(built, path.join(entry.parentPath, entry.name)));
	const manifest = readFileSync(path.join(example, 'manifest.toml'), 'utf8');
	const files: Record<string, string | Buffer> = {
		...Object.fromEntries(
			names.map((file) => [
				`ui/${file.replaceAll(path.sep, '/')}`,
				readFileSync(path.join(built, file))
			])
		),
		'manifest.toml': moduleId ? manifest.replace(/^id = .*$/m, `id = "${moduleId}"`) : manifest,
		'logic.wasm': EMPTY_COMPONENT
	};
	if (without) delete files[without];
	return pack(files);
};

const inUi = (ui: Record<string, string>) =>
	Object.fromEntries(Object.entries(ui).map(([name, content]) => [`ui/${name}`, content]));

/** A zip that stores the files as they are. */
const pack = (named: Record<string, string | Buffer>): Buffer => {
	const files = Object.entries(named);
	const contents: Buffer[] = [];
	const directory: Buffer[] = [];
	let offset = 0;
	for (const [name, content] of files) {
		const nameBytes = Buffer.from(name);
		const bytes = typeof content === 'string' ? Buffer.from(content) : content;
		// What the header of a file and its entry in the directory have in common.
		const facts = Buffer.alloc(26);
		facts.writeUInt16LE(VERSION, 0);
		facts.writeUInt16LE(DATE, 8);
		facts.writeUInt32LE(crc32(bytes), 10);
		facts.writeUInt32LE(bytes.length, 14);
		facts.writeUInt32LE(bytes.length, 18);
		facts.writeUInt16LE(nameBytes.length, 22);
		const header = Buffer.alloc(4);
		header.writeUInt32LE(LOCAL_FILE);
		const file = Buffer.concat([header, facts, nameBytes, bytes]);
		const entryStart = Buffer.alloc(6);
		entryStart.writeUInt32LE(DIRECTORY_ENTRY);
		entryStart.writeUInt16LE(VERSION, 4);
		const entryEnd = Buffer.alloc(14);
		entryEnd.writeUInt32LE(offset, 10);
		directory.push(entryStart, facts, entryEnd, nameBytes);
		contents.push(file);
		offset += file.length;
	}
	const directoryLength = Buffer.concat(directory).length;
	const end = Buffer.alloc(22);
	end.writeUInt32LE(END_OF_DIRECTORY);
	end.writeUInt16LE(files.length, 8);
	end.writeUInt16LE(files.length, 10);
	end.writeUInt32LE(directoryLength, 12);
	end.writeUInt32LE(offset, 16);
	return Buffer.concat([...contents, ...directory, end]);
};

/** A file of `modules/` as the JavaScript that goes into a package. */
export const moduleScript = (name: string): string =>
	stripTypeScriptTypes(
		readFileSync(new URL(`../modules/${name}.ts`, import.meta.url), { encoding: 'utf8' })
	);
