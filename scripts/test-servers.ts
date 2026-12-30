import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT_COMPOSE_PORTS = [8000, 9000, 9001];
const ICECAST_SOURCE_PASSWORD = 'hackme';
const SHOUTCAST_PASSWORD = 'hackme';
const SHOUTCAST_ADMIN_PASSWORD = 'hackmeadmin';
const SERVICES = ['icecast', 'shoutcast'];

/** The host ports. Shoutcast takes its sources on the port after the one for listeners. */
interface Ports {
	icecast: number;
	shoutcast: number;
}

const repoRoot = path.resolve(import.meta.dirname, '..');
const composeFile = path.join(repoRoot, 'dev', 'docker-compose.test.yml');
const envPath = path.join(repoRoot, 'dev', '.test-servers.env');

export const projectName = (checkoutPath: string): string =>
	`streamline-test-${createHash('sha256').update(checkoutPath).digest('hex').slice(0, 8)}`;

/** Binds the port, or any free one for 0, and gives the port it got. */
const bindPort = (port: number): Promise<number> =>
	new Promise((resolve, reject) => {
		const server = createServer();
		server.once('error', reject);
		server.listen(port, '127.0.0.1', () => {
			const address = server.address();
			const boundPort = typeof address === 'object' && address ? address.port : 0;
			server.close(() => resolve(boundPort));
		});
	});

const osFreePort = (): Promise<number> => bindPort(0);

const portIsFree = (port: number): Promise<boolean> =>
	bindPort(port).then(
		() => true,
		() => false
	);

export const freePort = async (nextPort: () => Promise<number> = osFreePort): Promise<number> => {
	for (;;) {
		const port = await nextPort();
		if (!ROOT_COMPOSE_PORTS.includes(port)) return port;
	}
};

/** The first of two free ports in a row. */
export const freePortPair = async (
	nextPort: () => Promise<number> = osFreePort,
	isFree: (port: number) => Promise<boolean> = portIsFree
): Promise<number> => {
	for (;;) {
		const port = await freePort(nextPort);
		const secondPort = port + 1;
		if (secondPort > 65535 || ROOT_COMPOSE_PORTS.includes(secondPort)) continue;
		if (await isFree(secondPort)) return port;
	}
};

const composeVariables = (ports: Ports): Record<string, string> => ({
	ICECAST_PORT: String(ports.icecast),
	SHOUTCAST_PORT: String(ports.shoutcast),
	SHOUTCAST_SOURCE_PORT: String(ports.shoutcast + 1)
});

export const envFileContents = (project: string, ports: Ports): string =>
	Object.entries({
		COMPOSE_PROJECT_NAME: project,
		...composeVariables(ports),
		ICECAST_SOURCE_PASSWORD,
		ICECAST_URL: `http://127.0.0.1:${ports.icecast}`,
		SHOUTCAST_PASSWORD,
		SHOUTCAST_ADMIN_PASSWORD,
		SHOUTCAST_URL: `http://127.0.0.1:${ports.shoutcast}`
	})
		.map(([key, value]) => `${key}=${value}\n`)
		.join('');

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

const compose = (project: string, ports: Ports, args: string[], quiet = false) =>
	spawnSync('docker', ['compose', '--project-name', project, '--file', composeFile, ...args], {
		env: { ...process.env, ...composeVariables(ports) },
		encoding: 'utf8',
		stdio: quiet ? 'pipe' : 'inherit'
	});

/** The ports in the env file, or 0 where it has none. */
const knownPorts = (): Ports => {
	const env = readEnvFile();
	return {
		icecast: Number(env?.ICECAST_PORT ?? 0),
		shoutcast: Number(env?.SHOUTCAST_PORT ?? 0)
	};
};

const runningServices = (project: string): string[] => {
	const psResult = compose(project, knownPorts(), ['ps', '--services'], true);
	return psResult.status === 0 ? psResult.stdout.split('\n').filter(Boolean) : [];
};

const printUrls = (services: string[]) => {
	const env = readEnvFile() ?? {};
	if (services.includes('icecast')) {
		console.log(`Icecast: ${env.ICECAST_URL} (source password: ${env.ICECAST_SOURCE_PASSWORD})`);
	}
	if (services.includes('shoutcast')) {
		console.log(
			`Shoutcast: ${env.SHOUTCAST_URL} (source port: ${env.SHOUTCAST_SOURCE_PORT}, password: ${env.SHOUTCAST_PASSWORD}, admin password: ${env.SHOUTCAST_ADMIN_PASSWORD})`
		);
	}
};

/** A server that runs keeps its port, unless the env file that knew it is gone. */
export const choosePorts = async (running: string[], known: Ports): Promise<Ports> => ({
	icecast: (running.includes('icecast') && known.icecast) || (await freePort()),
	shoutcast: (running.includes('shoutcast') && known.shoutcast) || (await freePortPair())
});

/** Starts the services, or all of them when none is named. */
const up = async (project: string, services: string[]) => {
	const running = runningServices(project);
	const ports = await choosePorts(running, knownPorts());
	writeFileSync(envPath, envFileContents(project, ports));
	// Those that run too: one whose port was lost has to move to its new one.
	const named = services.length > 0 ? [...services, ...running] : [];
	const upResult = compose(project, ports, ['up', '--detach', '--wait', ...named]);
	if (upResult.status !== 0) process.exit(upResult.status ?? 1);
	printUrls(runningServices(project));
};

const down = (project: string) => {
	const downResult = compose(project, knownPorts(), ['down', '--volumes', '--remove-orphans']);
	if (downResult.status !== 0) process.exit(downResult.status ?? 1);
	rmSync(envPath, { force: true });
};

const status = (project: string) => {
	const running = runningServices(project);
	if (running.length === 0) {
		console.log(`Test servers are down (project ${project}).`);
		return;
	}
	console.log(`Test servers are up (project ${project}).`);
	printUrls(running);
};

const printEnv = () => {
	if (existsSync(envPath)) process.stdout.write(readFileSync(envPath, 'utf8'));
};

const main = async (command: string | undefined, services: string[]) => {
	const project = projectName(repoRoot);
	const isKnown = (service: string) => SERVICES.includes(service);
	if (command === 'up' && services.every(isKnown)) await up(project, services);
	else if (command === 'down') down(project);
	else if (command === 'status') status(project);
	else if (command === 'env') printEnv();
	else {
		console.error('Usage: node scripts/test-servers.ts <up [icecast] [shoutcast]|down|status|env>');
		process.exit(2);
	}
};

if (import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
	await main(process.argv[2], process.argv.slice(3));
}
