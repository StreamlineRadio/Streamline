import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT_COMPOSE_PORTS = [8000, 9000, 9001];
const ICECAST_SOURCE_PASSWORD = 'hackme';

const repoRoot = path.resolve(import.meta.dirname, '..');
const composeFile = path.join(repoRoot, 'dev', 'docker-compose.test.yml');
const envPath = path.join(repoRoot, 'dev', '.test-servers.env');

export const projectName = (checkoutPath: string): string =>
	`streamline-test-${createHash('sha256').update(checkoutPath).digest('hex').slice(0, 8)}`;

const osFreePort = (): Promise<number> =>
	new Promise((resolve, reject) => {
		const server = createServer();
		server.once('error', reject);
		server.listen(0, '127.0.0.1', () => {
			const address = server.address();
			const port = typeof address === 'object' && address ? address.port : 0;
			server.close(() => resolve(port));
		});
	});

export const freePort = async (nextPort: () => Promise<number> = osFreePort): Promise<number> => {
	for (;;) {
		const port = await nextPort();
		if (!ROOT_COMPOSE_PORTS.includes(port)) return port;
	}
};

export const envFileContents = (project: string, icecastPort: number): string =>
	[
		`COMPOSE_PROJECT_NAME=${project}`,
		`ICECAST_PORT=${icecastPort}`,
		`ICECAST_SOURCE_PASSWORD=${ICECAST_SOURCE_PASSWORD}`,
		`ICECAST_URL=http://127.0.0.1:${icecastPort}`,
		''
	].join('\n');

export const parseEnvFile = (text: string): Record<string, string> =>
	Object.fromEntries(
		text
			.split('\n')
			.map((line) => line.trim())
			.filter((line) => line && !line.startsWith('#'))
			.map((line) => {
				const separator = line.indexOf('=');
				return [line.slice(0, separator), line.slice(separator + 1)];
			})
	);

const readEnvFile = (): Record<string, string> | undefined =>
	existsSync(envPath) ? parseEnvFile(readFileSync(envPath, 'utf8')) : undefined;

const compose = (project: string, icecastPort: number, args: string[], quiet = false) =>
	spawnSync('docker', ['compose', '--project-name', project, '--file', composeFile, ...args], {
		env: { ...process.env, ICECAST_PORT: String(icecastPort) },
		encoding: 'utf8',
		stdio: quiet ? 'pipe' : 'inherit'
	});

const isRunning = (project: string, icecastPort: number): boolean => {
	const psResult = compose(project, icecastPort, ['ps', '--quiet'], true);
	return psResult.status === 0 && psResult.stdout.trim() !== '';
};

const printUrls = (env: Record<string, string>) => {
	console.log(`Icecast: ${env.ICECAST_URL} (source password: ${env.ICECAST_SOURCE_PASSWORD})`);
};

const up = async (project: string) => {
	const existing = readEnvFile();
	const icecastPort =
		existing && isRunning(project, Number(existing.ICECAST_PORT))
			? Number(existing.ICECAST_PORT)
			: await freePort();
	const contents = envFileContents(project, icecastPort);
	writeFileSync(envPath, contents);
	const upResult = compose(project, icecastPort, ['up', '--detach', '--wait']);
	if (upResult.status !== 0) process.exit(upResult.status ?? 1);
	printUrls(parseEnvFile(contents));
};

const down = (project: string) => {
	const icecastPort = Number(readEnvFile()?.ICECAST_PORT ?? 0);
	const downResult = compose(project, icecastPort, ['down', '--volumes', '--remove-orphans']);
	rmSync(envPath, { force: true });
	if (downResult.status !== 0) process.exit(downResult.status ?? 1);
};

const status = (project: string) => {
	const env = readEnvFile();
	if (!env || !isRunning(project, Number(env.ICECAST_PORT))) {
		console.log(`Test servers are down (project ${project}).`);
		return;
	}
	console.log(`Test servers are up (project ${project}).`);
	printUrls(env);
};

const printEnv = () => {
	if (existsSync(envPath)) process.stdout.write(readFileSync(envPath, 'utf8'));
};

const main = async (command: string | undefined) => {
	const project = projectName(repoRoot);
	if (command === 'up') await up(project);
	else if (command === 'down') down(project);
	else if (command === 'status') status(project);
	else if (command === 'env') printEnv();
	else {
		console.error('Usage: node scripts/test-servers.ts <up|down|status|env>');
		process.exit(2);
	}
};

if (import.meta.url === pathToFileURL(process.argv[1]).href) await main(process.argv[2]);
