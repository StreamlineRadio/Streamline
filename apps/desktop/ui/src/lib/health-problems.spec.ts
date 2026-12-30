import { describe, expect, it } from 'vitest';
import { RecentProblems } from './health-problems';

const frame = (totals: Record<string, number> = {}) => ({
	cpuPercent: 3,
	lateBlocks: 0,
	deviceUnderruns: 0,
	deviceOverruns: 0,
	encoderDropoutsPcm: 0,
	encoderDropoutsNet: 0,
	bufferingEvents: 0,
	...totals
});

describe('RecentProblems', () => {
	it('lists nothing before the first frame', () => {
		expect(new RecentProblems().list()).toEqual([]);
	});

	it('takes the totals of the first frame as where it starts, whatever they are', () => {
		const problems = new RecentProblems();

		problems.record(frame({ lateBlocks: 40, deviceUnderruns: 2 }), 0);

		expect(problems.list()).toEqual([]);
	});

	it('lists what each total grew by since the frame before', () => {
		const problems = new RecentProblems();
		problems.record(frame({ lateBlocks: 40 }), 0);

		problems.record(frame({ lateBlocks: 43, bufferingEvents: 1 }), 1000);

		expect(problems.list()).toEqual([
			{ kind: 'lateBlocks', count: 3 },
			{ kind: 'bufferingEvents', count: 1 }
		]);
	});

	it('adds up what grew over several frames', () => {
		const problems = new RecentProblems();
		problems.record(frame(), 0);
		problems.record(frame({ deviceUnderruns: 1 }), 1000);
		problems.record(frame({ deviceUnderruns: 1 }), 2000);
		problems.record(frame({ deviceUnderruns: 3 }), 3000);

		expect(problems.list()).toEqual([{ kind: 'deviceUnderruns', count: 3 }]);
	});

	it('lists the kinds in a fixed order', () => {
		const problems = new RecentProblems();
		problems.record(frame(), 0);

		problems.record(
			frame({
				bufferingEvents: 5,
				encoderDropoutsNet: 4,
				encoderDropoutsPcm: 3,
				deviceOverruns: 6,
				deviceUnderruns: 2,
				lateBlocks: 1
			}),
			1000
		);

		expect(problems.list().map((problem) => problem.kind)).toEqual([
			'lateBlocks',
			'deviceUnderruns',
			'deviceOverruns',
			'encoderDropoutsPcm',
			'encoderDropoutsNet',
			'bufferingEvents'
		]);
	});

	it('forgets an incident once the frame that showed it is 60 seconds old', () => {
		const problems = new RecentProblems();
		problems.record(frame(), 0);
		problems.record(frame({ lateBlocks: 2 }), 1000);

		problems.record(frame({ lateBlocks: 2 }), 60_999);
		expect(problems.list()).toEqual([{ kind: 'lateBlocks', count: 2 }]);

		problems.record(frame({ lateBlocks: 2 }), 61_000);
		expect(problems.list()).toEqual([]);
	});

	it('forgets incidents one at a time', () => {
		const problems = new RecentProblems();
		problems.record(frame(), 0);
		problems.record(frame({ lateBlocks: 2 }), 1000);
		problems.record(frame({ lateBlocks: 5 }), 30_000);

		problems.record(frame({ lateBlocks: 5 }), 62_000);

		expect(problems.list()).toEqual([{ kind: 'lateBlocks', count: 3 }]);
	});

	it('does not count a total that went down', () => {
		const problems = new RecentProblems();
		problems.record(frame({ lateBlocks: 9 }), 0);

		problems.record(frame({ lateBlocks: 4 }), 1000);
		problems.record(frame({ lateBlocks: 5 }), 2000);

		expect(problems.list()).toEqual([{ kind: 'lateBlocks', count: 1 }]);
	});

	it('reads a total that is missing or not a number as 0', () => {
		const problems = new RecentProblems();
		problems.record({ lateBlocks: 'many' }, 0);

		problems.record(frame({ lateBlocks: 2 }), 1000);

		expect(problems.list()).toEqual([{ kind: 'lateBlocks', count: 2 }]);
	});

	it('leaves the list alone when there is no frame', () => {
		const problems = new RecentProblems();
		problems.record(frame(), 0);
		problems.record(frame({ lateBlocks: 1 }), 1000);

		problems.record(undefined, 2000);

		expect(problems.list()).toEqual([{ kind: 'lateBlocks', count: 1 }]);
	});
});
