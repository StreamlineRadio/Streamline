import type { ChildProcess } from 'node:child_process';

/** Processes this one started that lead a process group of their own. They end with this process. */
export const liveLeaders = new Set<ChildProcess>();

export const killGroup = (leader: ChildProcess): void => {
	if (leader.pid === undefined) return;
	try {
		if (process.platform === 'win32') leader.kill();
		else process.kill(-leader.pid, 'SIGTERM');
	} catch (err) {
		if ((err as NodeJS.ErrnoException).code !== 'ESRCH') throw err;
	}
};

const killLiveGroups = (): void => liveLeaders.forEach(killGroup);

process.once('exit', killLiveGroups);
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP'] as const) {
	process.once(signal, () => {
		killLiveGroups();
		process.kill(process.pid, signal);
	});
}
