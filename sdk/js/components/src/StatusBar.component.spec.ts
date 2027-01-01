import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { fireEvent, render, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import StatusBar from './StatusBar.svelte';

describe('StatusBar', () => {
	beforeEach(() => {
		vi.useFakeTimers();
		vi.setSystemTime(new Date(2026, 0, 1, 12, 0, 0));
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('shows the version', () => {
		const { getByText } = render(StatusBar, { version: '1.2.3' });
		expect(getByText(/v1\.2\.3/)).toBeTruthy();
	});

	it('leaves out the version and its separator while the version is empty', () => {
		const { container } = render(StatusBar, { version: '' });
		expect(container.textContent).not.toMatch(/\bv\b|\u2022/);
	});

	it('shows 0 encoders active without encoders', () => {
		const { getByText } = render(StatusBar, { version: '1.2.3' });
		expect(getByText('0 encoders active')).toBeTruthy();
	});

	it('updates the encoder count when the statuses change', async () => {
		const { getByText, rerender } = render(StatusBar, { version: '1.2.3' });
		await rerender({ encoderStatuses: [{ status: 'streaming' }] });
		expect(getByText('1 encoder active')).toBeTruthy();
	});

	it('counts connecting encoders as active', () => {
		const { getByText } = render(StatusBar, {
			version: '1.2.3',
			encoderStatuses: [{ status: 'connecting' }, { status: 'idle' }]
		});
		expect(getByText('1 encoder active')).toBeTruthy();
	});

	it('shows green color when encoders are active with no error', () => {
		const { container } = render(StatusBar, {
			version: '1.2.3',
			encoderStatuses: [{ status: 'streaming' }]
		});
		expect(container.querySelector('.text-green-500')).toBeTruthy();
	});

	it('shows error color when an encoder has error status', () => {
		const { container } = render(StatusBar, {
			version: '1.2.3',
			encoderStatuses: [{ status: 'streaming' }, { status: 'error' }]
		});
		expect(container.querySelector('.text-red-500')).toBeTruthy();
	});

	it('shows plural encoders when more than one active', () => {
		const { getByText } = render(StatusBar, {
			version: '1.2.3',
			encoderStatuses: [{ status: 'streaming' }, { status: 'streaming' }]
		});
		expect(getByText('2 encoders active')).toBeTruthy();
	});

	it('shows OFF AIR until the host says the app is on air', () => {
		const { getByText } = render(StatusBar, { version: '1.2.3' });
		expect(getByText('OFF AIR')).toBeTruthy();
	});

	it('shows ON AIR when the host says so, whatever the encoder statuses say', () => {
		const { getByText } = render(StatusBar, {
			version: '1.2.3',
			onAir: true,
			encoderStatuses: [{ status: 'error' }]
		});
		expect(getByText('ON AIR')).toBeTruthy();
	});

	it('stays off air for an encoder that is only connecting', () => {
		const { getByText } = render(StatusBar, {
			version: '1.2.3',
			encoderStatuses: [{ status: 'connecting' }]
		});
		expect(getByText('OFF AIR')).toBeTruthy();
	});

	it('shows CPU usage rounded to a whole percent', () => {
		const { getByText } = render(StatusBar, { version: '1.2.3', cpuUsage: 41.6 });
		expect(getByText('CPU: 42%')).toBeTruthy();
	});

	it('hides CPU usage when it is not given', () => {
		const { queryByText } = render(StatusBar, { version: '1.2.3' });
		expect(queryByText(/CPU:/)).toBeNull();
	});

	it('ticks the clock every second', async () => {
		const { getByText } = render(StatusBar, { version: '1.2.3' });
		expect(getByText('12:00:00')).toBeTruthy();
		await vi.advanceTimersByTimeAsync(1000);
		expect(getByText('12:00:01')).toBeTruthy();
	});

	describe('the master level', () => {
		it('shows the master level it is given', () => {
			const { getByRole } = render(StatusBar, { version: '1.2.3', masterLevel: [0.5, 0.25] });

			expect(getByRole('meter', { name: 'Master level' })).toHaveAttribute('aria-valuenow', '-6');
		});

		it('shows silence until it has a level', () => {
			const { getByRole } = render(StatusBar, { version: '1.2.3' });

			expect(getByRole('meter', { name: 'Master level' })).toHaveAttribute('aria-valuenow', '-60');
		});

		it('follows the level as it changes', async () => {
			const { getByRole, rerender } = render(StatusBar, { version: '1.2.3', masterLevel: [1, 1] });

			await rerender({ masterLevel: [0.1, 0.05] });

			expect(getByRole('meter')).toHaveAttribute('aria-valuenow', '-20');
		});
	});

	describe('the render load', () => {
		it('shows the render load rounded to a whole percent', () => {
			const { getByText } = render(StatusBar, { version: '1.2.3', renderLoad: 36.6 });

			expect(getByText('Load: 37%')).toBeTruthy();
		});

		it('shows a load above 100 % as it is, since the engine then falls behind', () => {
			const { getByText } = render(StatusBar, { version: '1.2.3', renderLoad: 250 });

			expect(getByText('Load: 250%')).toBeTruthy();
		});

		it('shows no more than 999 % of load or CPU', () => {
			const { getByText } = render(StatusBar, {
				version: '1.2.3',
				renderLoad: 12_345,
				cpuUsage: 5_000
			});

			expect(getByText('Load: 999%')).toBeTruthy();
			expect(getByText('CPU: 999%')).toBeTruthy();
		});

		it('hides the load when it is not given', () => {
			const { queryByText } = render(StatusBar, { version: '1.2.3' });

			expect(queryByText(/Load:/)).toBeNull();
		});
	});

	describe('the health warning', () => {
		const WARNING = 'Something went wrong in the last 60 seconds';

		it('shows no warning while nothing went wrong', () => {
			const { queryByRole, queryByText } = render(StatusBar, { version: '1.2.3' });

			expect(queryByRole('button', { name: WARNING })).toBeNull();
			expect(queryByRole('tooltip')).toBeNull();
			expect(queryByText(WARNING)).toBeNull();
		});

		it('shows a warning icon with a tooltip that says what went wrong', () => {
			const { getByRole } = render(StatusBar, {
				version: '1.2.3',
				warning: true,
				problems: [{ kind: 'lateBlocks', count: 3 }]
			});

			const icon = getByRole('button', { name: WARNING });
			const tooltip = getByRole('tooltip');
			expect(icon).toHaveAttribute('aria-describedby', tooltip.id);
			expect(within(tooltip).getByText(WARNING)).toBeTruthy();
			expect(within(tooltip).getByText('3 late audio blocks')).toBeTruthy();
		});

		it('lists every kind of problem it is given, in that order', () => {
			const { getByRole } = render(StatusBar, {
				version: '1.2.3',
				warning: true,
				problems: [
					{ kind: 'lateBlocks', count: 1 },
					{ kind: 'deviceUnderruns', count: 2 },
					{ kind: 'encoderDropoutsPcm', count: 4800 },
					{ kind: 'encoderDropoutsNet', count: 1200 },
					{ kind: 'bufferingEvents', count: 1 }
				]
			});

			const lines = within(getByRole('tooltip'))
				.getAllByRole('listitem')
				.map((line) => line.textContent);
			expect(lines).toEqual([
				'1 late audio block',
				'2 output underruns',
				'4800 audio frames dropped by an encoder',
				'1200 bytes dropped on the way to a server',
				'1 stream outage that skipped audio'
			]);
		});

		it('says only that something went wrong when it has no list to show', () => {
			const { getByRole, queryAllByRole } = render(StatusBar, { version: '1.2.3', warning: true });

			expect(within(getByRole('tooltip')).getByText(WARNING)).toBeTruthy();
			expect(queryAllByRole('listitem')).toHaveLength(0);
		});

		it('takes the warning away when the problems are gone', async () => {
			const { queryByRole, rerender } = render(StatusBar, {
				version: '1.2.3',
				warning: true,
				problems: [{ kind: 'deviceUnderruns', count: 1 }]
			});

			await rerender({ warning: false, problems: [] });

			expect(queryByRole('button', { name: WARNING })).toBeNull();
			expect(queryByRole('tooltip')).toBeNull();
		});

		it('draws the tooltip over the window, out of the layout of the bar', () => {
			const { getByRole } = render(StatusBar, { version: '1.2.3', warning: true });

			expect(getByRole('tooltip')).toHaveClass('absolute');
		});
	});

	describe('keeping every item in its place (class checks only, jsdom has no layout)', () => {
		const slot = (container: HTMLElement, name: string) =>
			container.querySelector<HTMLElement>(`[data-slot="${name}"]`)!;

		it('reserves the room of the longest value for CPU, load and the clock', () => {
			const { container } = render(StatusBar, { version: '1.2.3', cpuUsage: 1, renderLoad: 2 });

			expect(slot(container, 'cpu').dataset.widest).toBe('CPU: 999%');
			expect(slot(container, 'load').dataset.widest).toBe('Load: 999%');
			expect(slot(container, 'clock').dataset.widest).toBe('00:00:00');
		});

		it('keeps the CPU and load slots, empty, while there is no value yet', () => {
			const { container } = render(StatusBar, { version: '1.2.3' });

			expect(slot(container, 'cpu').textContent).toBe('');
			expect(slot(container, 'load').textContent).toBe('');
		});

		it('keeps the same elements when the values change', async () => {
			const { container, rerender } = render(StatusBar, {
				version: '1.2.3',
				cpuUsage: 9,
				renderLoad: 9
			});
			const before = ['cpu', 'load', 'clock', 'warning', 'encoders'].map((name) =>
				slot(container, name)
			);

			expect(before.every(Boolean)).toBe(true);

			await rerender({
				cpuUsage: 100,
				renderLoad: 100,
				warning: true,
				problems: [{ kind: 'lateBlocks', count: 1 }],
				encoderStatuses: [{ status: 'streaming' }, { status: 'streaming' }],
				onAir: true
			});

			const after = ['cpu', 'load', 'clock', 'warning', 'encoders'].map((name) =>
				slot(container, name)
			);
			after.forEach((element, index) => expect(element).toBe(before[index]));
		});

		it('keeps every label on one line, and lets the text of the tooltip wrap', () => {
			const { container, getByRole } = render(StatusBar, { version: '1.2.3', warning: true });

			expect(slot(container, 'status-bar')).toHaveClass('whitespace-nowrap');
			expect(getByRole('tooltip')).toHaveClass('whitespace-normal');
		});

		it('gives the warning slot the same size with and without a warning', async () => {
			const { container, rerender } = render(StatusBar, { version: '1.2.3' });
			const sizeClasses = () => slot(container, 'warning').className;
			const withoutWarning = sizeClasses();

			await rerender({ warning: true });

			expect(sizeClasses()).toBe(withoutWarning);
			expect(slot(container, 'warning')).toHaveClass('size-4');
		});
	});

	it('has no mark at the highest master level', () => {
		const { getByRole } = render(StatusBar, { version: '', masterLevel: [1, 1] });

		expect(getByRole('meter').querySelector('.level-peak')).toBeNull();
	});

	describe('the loudness of the master', () => {
		const LOUDNESS = {
			truePeak: [0.5, 0.25] as [number, number],
			momentaryLufs: -14.26,
			shortTermLufs: -0.04
		};
		const rows = (tooltip: HTMLElement) =>
			within(tooltip)
				.getAllByRole('definition')
				.map((value) => value.textContent);

		it('shows in a tooltip while the mouse is on the level, or the focus of the keyboard', async () => {
			const { getByRole, queryByRole } = render(StatusBar, {
				version: '',
				masterLoudness: LOUDNESS
			});
			const level = getByRole('button', { name: 'Master loudness' });
			expect(queryByRole('tooltip')).toBeNull();
			const timersWithoutTooltip = vi.getTimerCount();

			await fireEvent.pointerEnter(level);
			expect(rows(getByRole('tooltip'))).toEqual(['-14.3 LUFS', '0.0 LUFS', '-6.0 dBTP']);
			expect(level).toHaveAttribute('aria-describedby', getByRole('tooltip').id);
			await fireEvent.pointerLeave(level);
			expect(queryByRole('tooltip')).toBeNull();
			// What the events left behind for the next frame.
			await vi.advanceTimersByTimeAsync(20);
			expect(vi.getTimerCount()).toBe(timersWithoutTooltip);

			level.focus();
			await tick();
			expect(getByRole('tooltip')).toHaveTextContent('Momentary (0.4 s)');
			level.blur();
			await tick();
			expect(queryByRole('tooltip')).toBeNull();
		});

		it('does not show for the focus that a click gives', async () => {
			const { getByRole, queryByRole } = render(StatusBar, { version: '' });
			const level = getByRole('button', { name: 'Master loudness' });
			vi.spyOn(level, 'matches').mockImplementation((selector) => selector !== ':focus-visible');

			level.focus();
			await tick();

			expect(level).toHaveFocus();
			expect(queryByRole('tooltip')).toBeNull();
		});

		it('has a dash for what there is no loudness of', async () => {
			const { getByRole, rerender } = render(StatusBar, { version: '' });
			getByRole('button', { name: 'Master loudness' }).focus();
			await tick();
			expect(rows(getByRole('tooltip'))).toEqual(['–', '–', '–']);

			await rerender({
				masterLoudness: { truePeak: [0, 0], momentaryLufs: null, shortTermLufs: -23 }
			});
			await vi.advanceTimersByTimeAsync(200);
			expect(rows(getByRole('tooltip'))).toEqual(['–', '-23.0 LUFS', '–']);
		});

		it('holds the highest true peak for two seconds, and changes at most 5 times a second', async () => {
			const { getByRole, rerender } = render(StatusBar, {
				version: '',
				masterLoudness: LOUDNESS
			});
			getByRole('button', { name: 'Master loudness' }).focus();
			await tick();

			await rerender({
				masterLoudness: { truePeak: [0.1, 0.1], momentaryLufs: -30, shortTermLufs: -30 }
			});
			await vi.advanceTimersByTimeAsync(190);
			expect(rows(getByRole('tooltip'))[0]).toBe('-14.3 LUFS');
			await vi.advanceTimersByTimeAsync(1000);
			expect(rows(getByRole('tooltip'))).toEqual(['-30.0 LUFS', '-30.0 LUFS', '-6.0 dBTP']);
			await vi.advanceTimersByTimeAsync(5000);
			expect(rows(getByRole('tooltip'))[2]).toBe('-20.0 dBTP');
		});
	});

	describe('the loudness of the master against a target', () => {
		afterEach(() => {
			vi.restoreAllMocks();
		});

		const loudness = (shortTermLufs: number | null) => ({
			truePeak: [0.5, 0.25] as [number, number],
			momentaryLufs: -30,
			shortTermLufs
		});
		const show = async (shortTermLufs: number | null, loudnessTarget = -16) => {
			const statusBar = render(StatusBar, {
				version: '',
				masterLoudness: loudness(shortTermLufs),
				loudnessTarget
			});
			statusBar.getByRole('button', { name: 'Master loudness' }).focus();
			await tick();
			return statusBar;
		};
		const comparison = (tooltip: HTMLElement) => within(tooltip).getByTestId('loudness-comparison');
		const comparisonText = (tooltip: HTMLElement) => comparison(tooltip).textContent?.trim();

		it('has no line for it without a target', async () => {
			const { getByRole } = render(StatusBar, { version: '', masterLoudness: loudness(-14) });
			getByRole('button', { name: 'Master loudness' }).focus();
			await tick();

			expect(within(getByRole('tooltip')).queryByTestId('loudness-comparison')).toBeNull();
			expect(getByRole('tooltip')).not.toHaveTextContent('target');
		});

		it.each([
			[-13.9, -16, '2.1 LU above the target of -16 LUFS'],
			[-19.46, -16, '3.5 LU below the target of -16 LUFS'],
			[-14.9, -16, '1.1 LU above the target of -16 LUFS'],
			[-17.06, -16, '1.1 LU below the target of -16 LUFS'],
			[-6.7, -23, '16.3 LU above the target of -23 LUFS'],
			[-12, -14.5, '2.5 LU above the target of -14.5 LUFS']
		])('says that %f LUFS against %f is "%s"', async (shortTermLufs, target, expected) => {
			const { getByRole } = await show(shortTermLufs, target);

			expect(comparisonText(getByRole('tooltip'))).toBe(expected);
		});

		it.each([-16, -15, -17, -14.96, -17.04])(
			'says "On target" for %f LUFS, which is 1 LU or less from -16',
			async (shortTermLufs) => {
				const { getByRole } = await show(shortTermLufs);

				expect(comparisonText(getByRole('tooltip'))).toBe('On target');
			}
		);

		it('has a dash in silence, and before there is a reading', async () => {
			const { getByRole, rerender } = render(StatusBar, { version: '', loudnessTarget: -16 });
			getByRole('button', { name: 'Master loudness' }).focus();
			await tick();
			expect(comparisonText(getByRole('tooltip'))).toBe('–');

			await rerender({ masterLoudness: loudness(null) });
			await vi.advanceTimersByTimeAsync(200);
			expect(comparisonText(getByRole('tooltip'))).toBe('–');
		});

		it('follows the short-term loudness, at most 5 times a second', async () => {
			const { getByRole, rerender } = await show(-14);

			await rerender({ masterLoudness: loudness(-20) });
			await vi.advanceTimersByTimeAsync(190);
			expect(comparisonText(getByRole('tooltip'))).toBe('2.0 LU above the target of -16 LUFS');
			await vi.advanceTimersByTimeAsync(10);
			expect(comparisonText(getByRole('tooltip'))).toBe('4.0 LU below the target of -16 LUFS');
		});

		it('keeps room for the widest line, whatever the line says', async () => {
			const { getByRole, rerender } = await show(-14);
			const widest = '88.8 LU above the target of -16 LUFS\n88.8 LU below the target of -16 LUFS';

			expect(comparison(getByRole('tooltip'))).toHaveAttribute('data-widest', widest);
			await rerender({ masterLoudness: loudness(null) });
			await vi.advanceTimersByTimeAsync(200);
			expect(comparison(getByRole('tooltip'))).toHaveAttribute('data-widest', widest);
		});

		it('speaks Dutch on a Dutch system', async () => {
			vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['nl-NL']);
			const { getByRole, rerender } = render(StatusBar, {
				version: '',
				masterLoudness: loudness(-13.9),
				loudnessTarget: -16
			});
			getByRole('button', { name: 'Luidheid van de master' }).focus();
			await tick();
			expect(comparisonText(getByRole('tooltip'))).toBe('2,1 LU boven het doel van -16 LUFS');

			await rerender({ masterLoudness: loudness(-19.46) });
			await vi.advanceTimersByTimeAsync(200);
			expect(comparisonText(getByRole('tooltip'))).toBe('3,5 LU onder het doel van -16 LUFS');

			await rerender({ masterLoudness: loudness(-16) });
			await vi.advanceTimersByTimeAsync(200);
			expect(comparisonText(getByRole('tooltip'))).toBe('Op het doel');
		});
	});
});
