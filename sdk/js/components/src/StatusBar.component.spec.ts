import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render } from '@testing-library/svelte';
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
});
