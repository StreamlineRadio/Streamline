import assert from 'node:assert/strict';
import { isRecord, type DevInspect } from './dev-inspect.ts';

/** The health fields that count audio that went wrong. */
const COUNTERS = [
	'lateBlocks',
	'lateEvents',
	'deviceUnderruns',
	'deviceOverruns',
	'encoderDropoutsPcm',
	'encoderDropoutsNet',
	'bufferingEvents'
];

export interface Stats {
	health: Record<string, unknown>;
	engine: Record<string, unknown>;
	/** Goes up with every change the store publishes. */
	storeSeq: number;
}

export const readStats = async (inspect: DevInspect): Promise<Stats> => {
	const stats = await inspect.call('stats');
	assert.ok(
		isRecord(stats) &&
			isRecord(stats.health) &&
			isRecord(stats.engine) &&
			typeof stats.storeSeq === 'number',
		JSON.stringify(stats)
	);
	return { health: stats.health, engine: stats.engine, storeSeq: stats.storeSeq };
};

/**
 * Fails when health has ever counted lost audio or raised its warning. Without real-time priority
 * late blocks are expected, so then late blocks, and the warning they alone raise, pass.
 */
export const assertNothingWentWrong = (health: Stats['health']): void => {
	const frame = JSON.stringify(health);
	const lateBlocksExpected = Number(health.realtimeFallbacks) > 0;
	for (const counter of COUNTERS) {
		if (counter === 'lateBlocks' && lateBlocksExpected) continue;
		assert.equal(health[counter], 0, frame);
	}
	const warnsOfLateBlocks = lateBlocksExpected && Number(health.lateBlocks) > 0;
	if (!warnsOfLateBlocks) assert.equal(health.warning, false, frame);
};
