import type { HealthProblem, HealthProblemKind } from '@streamline/components/internal';
import type { StoreState } from './store-mirror';

/** The host's warning stays up this long after the last thing that went wrong. */
const WINDOW_MS = 60_000;

/** The totals of a health frame that count something that went wrong, in the order they are listed. */
const KINDS: HealthProblemKind[] = [
	'lateBlocks',
	'deviceUnderruns',
	'deviceOverruns',
	'encoderDropoutsPcm',
	'encoderDropoutsNet',
	'bufferingEvents'
];

type Totals = Record<HealthProblemKind, number>;

const readTotals = (frame: StoreState): Totals =>
	Object.fromEntries(
		KINDS.map((kind) => [kind, typeof frame[kind] === 'number' ? frame[kind] : 0])
	) as Totals;

/**
 * Health publishes totals since the app started. This turns them into what grew in the last
 * 60 seconds, as far as this window has seen: the first frame is where it starts counting, so
 * problems from before then are not in the list.
 */
export class RecentProblems {
	#previous: Totals | undefined;
	#incidents: { at: number; kind: HealthProblemKind; count: number }[] = [];

	/** Takes the next health frame, which arrived at `nowMs`. */
	record(frame: StoreState | undefined, nowMs: number) {
		if (!frame) return;
		const totals = readTotals(frame);
		for (const kind of KINDS) {
			const grown = this.#previous ? totals[kind] - this.#previous[kind] : 0;
			if (grown > 0) this.#incidents.push({ at: nowMs, kind, count: grown });
		}
		this.#previous = totals;
		this.#incidents = this.#incidents.filter((incident) => nowMs - incident.at < WINDOW_MS);
	}

	list(): HealthProblem[] {
		return KINDS.map((kind) => ({
			kind,
			count: this.#incidents
				.filter((incident) => incident.kind === kind)
				.reduce((sum, incident) => sum + incident.count, 0)
		})).filter((problem) => problem.count > 0);
	}
}
