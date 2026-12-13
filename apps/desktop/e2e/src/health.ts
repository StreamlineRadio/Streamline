import assert from 'node:assert/strict';
import { isRecord, type DevInspect } from './dev-inspect.ts';

/** The health fields that count audio that went wrong. */
const COUNTERS = [
	'lateBlocks',
	'deviceUnderruns',
	'encoderDropoutsPcm',
	'encoderDropoutsNet',
	'bufferingEvents'
];

export interface Stats {
	health: Record<string, unknown>;
	/** Goes up with every change the store publishes. */
	storeSeq: number;
}

export const readStats = async (inspect: DevInspect): Promise<Stats> => {
	const stats = await inspect.call('stats');
	assert.ok(
		isRecord(stats) && isRecord(stats.health) && typeof stats.storeSeq === 'number',
		JSON.stringify(stats)
	);
	return { health: stats.health, storeSeq: stats.storeSeq };
};

/** Fails when health has ever counted lost audio or raised its warning. */
export const assertNothingWentWrong = (health: Stats['health']): void => {
	for (const counter of COUNTERS) assert.equal(health[counter], 0, JSON.stringify(health));
	assert.equal(health.warning, false, JSON.stringify(health));
};
