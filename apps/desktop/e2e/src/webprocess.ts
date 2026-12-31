import { readdir, readFile } from 'node:fs/promises';

interface ProcessEntry {
	id: number;
	parentId: number;
	name: string;
}

const readProcess = async (id: string): Promise<ProcessEntry | undefined> => {
	try {
		const stat = await readFile(`/proc/${id}/stat`, 'utf8');
		// The name sits in parentheses and may itself hold spaces and parentheses.
		const nameEnd = stat.lastIndexOf(')');
		const [, parentId] = stat.slice(nameEnd + 2).split(' ');
		return {
			id: Number(id),
			parentId: Number(parentId),
			name: stat.slice(stat.indexOf('(') + 1, nameEnd)
		};
	} catch {
		return undefined;
	}
};

const readProcesses = async (): Promise<ProcessEntry[]> => {
	const ids = (await readdir('/proc')).filter((entry) => /^\d+$/.test(entry));
	const entries = await Promise.all(ids.map(readProcess));
	return entries.filter((entry) => entry !== undefined);
};

const runsWithDataDir = async (id: number, dataDir: string): Promise<boolean> => {
	try {
		const environment = await readFile(`/proc/${id}/environ`, 'utf8');
		return environment.split('\0').includes(`STREAMLINE_DATA_DIR=${dataDir}`);
	} catch {
		return false;
	}
};

const appsOf = async (dataDir: string, processes: ProcessEntry[]): Promise<ProcessEntry[]> => {
	const apps = await Promise.all(
		processes
			.filter((entry) => entry.name === 'streamline')
			.map(async (entry) => ((await runsWithDataDir(entry.id, dataDir)) ? entry : undefined))
	);
	return apps.filter((entry) => entry !== undefined);
};

/** Linux only. The process ids of the apps that run on `dataDir`, second launches included. */
export const appProcessIds = async (dataDir: string): Promise<number[]> =>
	(await appsOf(dataDir, await readProcesses())).map((entry) => entry.id);

const webProcessesOf = async (dataDir: string): Promise<ProcessEntry[]> => {
	const processes = await readProcesses();
	const familyIds = new Set((await appsOf(dataDir, processes)).map((entry) => entry.id));
	for (const entry of processes) {
		if (familyIds.has(entry.parentId)) familyIds.add(entry.id);
	}
	return processes.filter(
		(entry) => familyIds.has(entry.id) && entry.name.startsWith('WebKitWebProc')
	);
};

/** Linux only. The web processes of the app that runs on `dataDir`, one for every window. */
export const webProcessIds = async (dataDir: string): Promise<number[]> =>
	(await webProcessesOf(dataDir)).map((entry) => entry.id);

/** Linux only. Kills the web processes of the app that runs on `dataDir`, and of no other app. */
export const killWebProcesses = async (dataDir: string): Promise<number> => {
	const webProcesses = await webProcessesOf(dataDir);
	for (const entry of webProcesses) process.kill(entry.id, 'SIGKILL');
	return webProcesses.length;
};

/**
 * Linux only. The environment each web process of the app on `dataDir` was started with, as
 * `NAME=value` entries. Empty while there is no web process yet.
 */
export const webProcessEnvironments = async (dataDir: string): Promise<string[][]> => {
	const webProcesses = await webProcessesOf(dataDir);
	return Promise.all(
		webProcesses.map(async (entry) =>
			(await readFile(`/proc/${entry.id}/environ`, 'utf8')).split('\0').filter(Boolean)
		)
	);
};
