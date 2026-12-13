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

/** Linux only. Kills the web processes of the app that runs on `dataDir`, and of no other app. */
export const killWebProcesses = async (dataDir: string): Promise<number> => {
	const processes = await readProcesses();
	const apps = await Promise.all(
		processes
			.filter((entry) => entry.name === 'streamline')
			.map(async (entry) => ((await runsWithDataDir(entry.id, dataDir)) ? entry : undefined))
	);
	const familyIds = new Set(apps.filter((entry) => entry !== undefined).map((entry) => entry.id));
	for (const entry of processes) {
		if (familyIds.has(entry.parentId)) familyIds.add(entry.id);
	}
	const webProcesses = processes.filter(
		(entry) => familyIds.has(entry.id) && entry.name.startsWith('WebKitWebProc')
	);
	for (const entry of webProcesses) process.kill(entry.id, 'SIGKILL');
	return webProcesses.length;
};
