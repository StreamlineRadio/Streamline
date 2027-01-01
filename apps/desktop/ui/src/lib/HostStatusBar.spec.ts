import { render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, StoreMessage, StoreUpdate } from './bindings';
import HostStatusBar from './HostStatusBar.svelte';
import { HostStore } from './store.svelte';

const { storeSubscribe, storeAck } = vi.hoisted(() => ({
	storeSubscribe: vi.fn(),
	storeAck: vi.fn()
}));

vi.mock('./bindings', () => ({ commands: { storeSubscribe, storeAck } }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

const ENCODER = 'streamline:encoder@1';
const HEALTH = 'streamline:health@1';
const METERS = 'streamline:meters@1';
const ON_AIR = 'streamline:on-air@1';
const WARNING = 'Something went wrong in the last 60 seconds';

const encoderState = (state: string) => ({
	state,
	lastError: null,
	bytes: 0,
	secondsEncoded: 0,
	bitrateKbps: 128,
	listeners: null,
	dropoutsPcm: 0,
	dropoutsNet: 0,
	bufferedSeconds: 0
});

const healthFrame = (changes: Record<string, unknown> = {}) => ({
	cpuPercent: 0,
	renderLoadPercent: 0,
	lateBlocks: 0,
	lateEvents: 0,
	deviceUnderruns: 0,
	encoderDropoutsPcm: 0,
	encoderDropoutsNet: 0,
	bufferingEvents: 0,
	realtimeFallbacks: 0,
	refusedJobs: 0,
	warning: false,
	...changes
});

describe('HostStatusBar', () => {
	let seq: number;
	let hostSends: (messages: StoreMessage[]) => Promise<void>;
	let hostSendsLive: (values: LiveValue[]) => Promise<void>;

	const snapshot = (entries: { instance: string; interface: string; state: object }[]) =>
		({ kind: 'snapshot', epoch: 1, seq: ++seq, entries }) as StoreMessage;
	const patch = (instance: string, storeInterface: string, changes: object) =>
		({
			kind: 'patch',
			epoch: 1,
			seq: ++seq,
			instance,
			interface: storeInterface,
			changes
		}) as StoreMessage;

	const showStatusBar = async () => {
		const store = new HostStore();
		await store.connect();
		const [onUpdate] = storeSubscribe.mock.calls.at(-1) as [
			{ onmessage: (update: StoreUpdate) => void }
		];
		hostSends = async (messages) => {
			onUpdate.onmessage({ messages, live: [] });
			await tick();
		};
		hostSendsLive = async (values) => {
			onUpdate.onmessage({ messages: [], live: values });
			await tick();
		};
		return render(HostStatusBar, { store, version: '1.2.3' });
	};

	beforeEach(() => {
		seq = 0;
		storeSubscribe.mockReset().mockResolvedValue(undefined);
		storeAck.mockReset().mockResolvedValue(undefined);
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('shows the version', async () => {
		await showStatusBar();

		expect(screen.getByText(/v1\.2\.3/)).toBeInTheDocument();
	});

	describe('on air and the encoders', () => {
		const withEncoders = (onAir: boolean, ...states: [string, string][]) =>
			snapshot([
				{ instance: 'host', interface: ON_AIR, state: { active: onAir } },
				...states.map(([instance, state]) => ({
					instance,
					interface: ENCODER,
					state: encoderState(state)
				}))
			]);

		it('is off air with no encoders until the host says otherwise', async () => {
			await showStatusBar();

			expect(screen.getByText('OFF AIR')).toBeInTheDocument();
			expect(screen.getByText('0 encoders active')).toBeInTheDocument();
		});

		it('counts the live encoder next to ON AIR', async () => {
			await showStatusBar();

			await hostSends([withEncoders(true, ['main', 'live'])]);

			expect(screen.getByText('ON AIR')).toBeInTheDocument();
			expect(screen.getByText('1 encoder active')).toBeInTheDocument();
		});

		it('counts an encoder that reconnects after an outage, which is still on air', async () => {
			await showStatusBar();

			await hostSends([withEncoders(true, ['main', 'reconnecting'])]);

			expect(screen.getByText('ON AIR')).toBeInTheDocument();
			expect(screen.getByText('1 encoder active')).toBeInTheDocument();
		});

		it('counts an encoder that is making its first connection, while off air', async () => {
			await showStatusBar();

			await hostSends([withEncoders(false, ['main', 'connecting'])]);

			expect(screen.getByText('OFF AIR')).toBeInTheDocument();
			expect(screen.getByText('1 encoder active')).toBeInTheDocument();
		});

		it('counts every encoder that is active, and none that stopped', async () => {
			await showStatusBar();

			await hostSends([
				withEncoders(true, ['main', 'live'], ['backup', 'live'], ['old', 'stopped'])
			]);

			expect(screen.getByText('2 encoders active')).toBeInTheDocument();
		});

		it('turns red when an encoder failed while another is active', async () => {
			const { container } = await showStatusBar();

			await hostSends([withEncoders(true, ['main', 'live'], ['backup', 'failed'])]);

			expect(screen.getByText('1 encoder active')).toHaveClass('text-red-500');
			expect(container.querySelector('.text-green-500')).toBeNull();
		});

		it('is green while every active encoder is fine', async () => {
			await showStatusBar();

			await hostSends([withEncoders(true, ['main', 'live'])]);

			expect(screen.getByText('1 encoder active')).toHaveClass('text-green-500');
		});

		it('follows an encoder that stops', async () => {
			await showStatusBar();
			await hostSends([withEncoders(true, ['main', 'live'])]);

			await hostSends([
				patch('main', ENCODER, { state: 'stopped' }),
				patch('host', ON_AIR, { active: false })
			]);

			expect(screen.getByText('OFF AIR')).toBeInTheDocument();
			expect(screen.getByText('0 encoders active')).toBeInTheDocument();
		});
	});

	describe('health', () => {
		const healthSnapshot = (changes: Record<string, unknown> = {}) =>
			snapshot([{ instance: 'host', interface: HEALTH, state: healthFrame(changes) }]);

		it('shows no CPU or load before the host has published health', async () => {
			await showStatusBar();

			expect(screen.queryByText(/CPU:/)).not.toBeInTheDocument();
			expect(screen.queryByText(/Load:/)).not.toBeInTheDocument();
		});

		it('shows the CPU and the render load of the latest frame', async () => {
			await showStatusBar();
			await hostSends([healthSnapshot({ cpuPercent: 41.6, renderLoadPercent: 7.2 })]);

			expect(screen.getByText('CPU: 42%')).toBeInTheDocument();
			expect(screen.getByText('Load: 7%')).toBeInTheDocument();

			await hostSends([patch('host', HEALTH, { cpuPercent: 12, renderLoadPercent: 130 })]);

			expect(screen.getByText('CPU: 12%')).toBeInTheDocument();
			expect(screen.getByText('Load: 130%')).toBeInTheDocument();
		});

		it('shows no warning while nothing went wrong', async () => {
			await showStatusBar();
			await hostSends([healthSnapshot()]);

			expect(screen.queryByRole('button', { name: WARNING })).not.toBeInTheDocument();
		});

		it('warns, and lists what grew since the window saw the first frame', async () => {
			await showStatusBar();
			await hostSends([healthSnapshot({ lateBlocks: 5 })]);

			await hostSends([
				patch('host', HEALTH, { lateBlocks: 8, deviceUnderruns: 1, warning: true })
			]);

			expect(screen.getByRole('button', { name: WARNING })).toBeInTheDocument();
			const tooltip = screen.getByRole('tooltip');
			expect(within(tooltip).getByText('3 late audio blocks')).toBeInTheDocument();
			expect(within(tooltip).getByText('1 output underrun')).toBeInTheDocument();
		});

		it('says only that something went wrong for a warning from before it saw any frame', async () => {
			await showStatusBar();

			await hostSends([healthSnapshot({ lateBlocks: 9, warning: true })]);

			const tooltip = screen.getByRole('tooltip');
			expect(within(tooltip).getByText(WARNING)).toBeInTheDocument();
			expect(within(tooltip).queryAllByRole('listitem')).toHaveLength(0);
		});

		it('drops the warning and its list a minute after the problems, when the host does', async () => {
			vi.useFakeTimers({ now: new Date(2026, 0, 1, 12, 0, 0) });
			await showStatusBar();
			await hostSends([healthSnapshot()]);
			await vi.advanceTimersByTimeAsync(1000);
			await hostSends([patch('host', HEALTH, { encoderDropoutsPcm: 4800, warning: true })]);
			expect(
				within(screen.getByRole('tooltip')).getByText('4800 audio frames dropped by an encoder')
			).toBeInTheDocument();

			await vi.advanceTimersByTimeAsync(59_000);
			await hostSends([patch('host', HEALTH, { cpuPercent: 2 })]);
			expect(screen.getByRole('tooltip')).toBeInTheDocument();

			await vi.advanceTimersByTimeAsync(1000);
			await hostSends([patch('host', HEALTH, { cpuPercent: 3, warning: false })]);

			expect(screen.queryByRole('button', { name: WARNING })).not.toBeInTheDocument();
			expect(screen.queryByRole('tooltip')).not.toBeInTheDocument();
		});

		describe('when the system clock steps', () => {
			const TEN_MINUTES_MS = 600_000;
			const lateBlocksSeen = async (lateBlocks: number) => {
				await vi.advanceTimersByTimeAsync(1000);
				await hostSends([patch('host', HEALTH, { lateBlocks, warning: true })]);
			};

			beforeEach(async () => {
				vi.useFakeTimers({ now: new Date(2026, 0, 1, 12, 0, 0) });
				await showStatusBar();
				await hostSends([healthSnapshot()]);
				await lateBlocksSeen(2);
				expect(
					within(screen.getByRole('tooltip')).getByText('2 late audio blocks')
				).toBeInTheDocument();
			});

			it('forgets the problems a minute of running time after them, also when the clock stepped back', async () => {
				vi.setSystemTime(Date.now() - TEN_MINUTES_MS);

				await vi.advanceTimersByTimeAsync(58_000);
				await hostSends([patch('host', HEALTH, { cpuPercent: 2 })]);
				expect(screen.getByText('2 late audio blocks')).toBeInTheDocument();

				await vi.advanceTimersByTimeAsync(2000);
				await hostSends([patch('host', HEALTH, { cpuPercent: 3 })]);
				expect(screen.queryByText('2 late audio blocks')).not.toBeInTheDocument();
			});

			it('lists only the new problems after the host warns again, also when the clock stepped back', async () => {
				vi.setSystemTime(Date.now() - TEN_MINUTES_MS);
				await vi.advanceTimersByTimeAsync(60_000);
				await hostSends([patch('host', HEALTH, { warning: false })]);

				await lateBlocksSeen(3);

				const tooltip = screen.getByRole('tooltip');
				expect(within(tooltip).getByText('1 late audio block')).toBeInTheDocument();
				expect(within(tooltip).queryByText(/3 late audio blocks/)).not.toBeInTheDocument();
			});

			it('keeps the problems while the host warns, also when the clock stepped forward', async () => {
				vi.setSystemTime(Date.now() + TEN_MINUTES_MS);

				await vi.advanceTimersByTimeAsync(1000);
				await hostSends([patch('host', HEALTH, { cpuPercent: 2 })]);

				expect(screen.getByText('2 late audio blocks')).toBeInTheDocument();
			});
		});
	});

	describe('the master level', () => {
		const meter = () => screen.getByRole('meter', { name: 'Master level' });

		it('is silent while the host has no master meter', async () => {
			await showStatusBar();

			expect(meter()).toHaveAttribute('aria-valuenow', '-60');
		});

		it('follows the RMS of the master meter, as the host sends it live', async () => {
			await showStatusBar();
			await hostSends([
				snapshot([{ instance: 'master', interface: METERS, state: { peak: [0, 0], rms: [0, 0] } }])
			]);

			await hostSendsLive([
				{ instance: 'master', interface: METERS, field: 'rms', value: [0.5, 0.1] }
			]);
			expect(meter()).toHaveAttribute('aria-valuenow', '-6');

			await hostSendsLive([
				{ instance: 'master', interface: METERS, field: 'rms', value: [0.01, 0.1] }
			]);
			expect(meter()).toHaveAttribute('aria-valuenow', '-20');
		});

		it('shows the loudness of the master in the tooltip', async () => {
			await showStatusBar();
			const loudness = { truePeak: [0.5, 0.5], momentaryLufs: null, shortTermLufs: null };
			await hostSends([
				snapshot([{ instance: 'master', interface: 'streamline:master@1', state: { loudness } }])
			]);
			screen.getByRole('button', { name: 'Master loudness' }).focus();
			await tick();
			expect(screen.getByRole('tooltip')).toHaveTextContent('-6.0 dBTP');

			await hostSendsLive([
				{
					instance: 'master',
					interface: 'streamline:master@1',
					field: 'loudness',
					value: { ...loudness, momentaryLufs: -14, shortTermLufs: -16.5 }
				}
			]);

			await waitFor(() => expect(screen.getByRole('tooltip')).toHaveTextContent('-14.0 LUFS'));
			expect(screen.getByRole('tooltip')).toHaveTextContent('-16.5 LUFS');
		});

		it('compares the loudness with the target that is stored, and not without one', async () => {
			await showStatusBar();
			const loudness = { truePeak: [0.5, 0.5], momentaryLufs: -30, shortTermLufs: -13.9 };
			const settings = 'streamline:settings@1';
			await hostSends([
				snapshot([
					{ instance: 'master', interface: 'streamline:master@1', state: { loudness } },
					{ instance: 'host', interface: settings, state: { 'ui.loudnessTarget': 0 } }
				])
			]);
			screen.getByRole('button', { name: 'Master loudness' }).focus();
			await tick();
			expect(screen.getByRole('tooltip')).not.toHaveTextContent('target');

			await hostSends([patch('host', settings, { 'ui.loudnessTarget': -16 })]);
			await waitFor(() =>
				expect(screen.getByRole('tooltip')).toHaveTextContent('2.1 LU above the target of -16 LUFS')
			);

			await hostSends([patch('host', settings, { 'ui.loudnessTarget': 0 })]);
			await waitFor(() => expect(screen.getByRole('tooltip')).not.toHaveTextContent('target'));
		});

		it('ignores the meter of another node', async () => {
			await showStatusBar();

			await hostSends([
				snapshot([{ instance: 'node-1', interface: METERS, state: { peak: [1, 1], rms: [1, 1] } }])
			]);

			expect(meter()).toHaveAttribute('aria-valuenow', '-60');
		});

		it('shows silence for levels it cannot read', async () => {
			await showStatusBar();

			await hostSends([
				snapshot([{ instance: 'master', interface: METERS, state: { peak: 'loud', rms: [1] } }])
			]);

			expect(meter()).toHaveAttribute('aria-valuenow', '-60');
		});
	});
});
