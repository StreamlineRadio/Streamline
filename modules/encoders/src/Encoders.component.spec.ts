import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, waitFor, within } from '@testing-library/svelte';
import { flushSync } from 'svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

import Encoders from './Encoders.svelte';
import { fakeHost, liveStatus, savedEncoder } from './fake-host';

async function renderWith(...saved: ReturnType<typeof savedEncoder>[]) {
	const fake = fakeHost(saved);
	const view = render(Encoders, { host: fake.host });
	await waitFor(() => expect(fake.host.list).toHaveBeenCalled());
	return { ...fake, ...view };
}

describe('Encoders', () => {
	it('says there are none yet', async () => {
		const { findByText } = await renderWith();

		expect(await findByText('No encoders yet')).toBeInTheDocument();
	});

	it('lists each encoder with its format and target, off until it starts', async () => {
		const { findByText, getByText } = await renderWith(savedEncoder({ channels: 1 }));

		expect(await findByText('Main stream')).toBeInTheDocument();
		expect(getByText('radio.example:8000/live')).toBeInTheDocument();
		expect(getByText(/MP3 · 128 kbps · 44.1 kHz/)).toBeInTheDocument();
		expect(getByText('Mono')).toBeInTheDocument();
		expect(getByText('Off')).toBeInTheDocument();
	});

	it('shows the time, data, listeners and dropped audio of a live encoder', async () => {
		const { findByText, statuses, getByText, getByTitle } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set('main', liveStatus());
		flushSync();

		expect(getByText('Live')).toBeInTheDocument();
		expect(getByText('1 live')).toBeInTheDocument();
		expect(getByText('01:02:05')).toBeInTheDocument();
		expect(getByText('1.5 KB')).toBeInTheDocument();
		expect(getByText('–')).toBeInTheDocument();
		expect(getByText('0.5 s')).toBeInTheDocument();
		expect(getByTitle('Stop')).toBeInTheDocument();
	});

	it('shows zeros until the first live counts of a run arrive', async () => {
		const { findByText, statuses, getByText, queryByText } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set('main', { state: 'connecting', lastError: null, bitrateKbps: 128 });
		flushSync();

		expect(getByText('Connecting')).toBeInTheDocument();
		expect(getByText('00:00:00')).toBeInTheDocument();
		expect(getByText('0 B')).toBeInTheDocument();
		expect(getByText('0.0 s')).toBeInTheDocument();
		expect(queryByText(/NaN/)).not.toBeInTheDocument();
	});

	it('shows why a failed encoder stopped, like a refused password', async () => {
		const { findByText, statuses, getByText, getByTitle } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set('main', liveStatus({ state: 'failed', lastError: 'auth' }));
		flushSync();

		expect(getByText('Failed')).toBeInTheDocument();
		expect(getByText('The server refused the user name or password.')).toBeInTheDocument();
		expect(getByTitle('Start')).toBeInTheDocument();
	});

	it('shows the error a reconnect is waiting on, and not the one a live stream got past', async () => {
		const { findByText, statuses, queryByText } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set('main', liveStatus({ state: 'reconnecting', lastError: 'network' }));
		flushSync();
		expect(queryByText("Can't reach the server.")).toBeInTheDocument();
		statuses.set('main', liveStatus({ state: 'live', lastError: 'network' }));
		flushSync();

		expect(queryByText("Can't reach the server.")).not.toBeInTheDocument();
	});

	it('starts an encoder with its config, TLS included, and stops a running one', async () => {
		const { findByTitle, host, statuses, getByTitle } = await renderWith(
			savedEncoder({ tls: true })
		);

		await fireEvent.click(await findByTitle('Start'));
		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();
		await fireEvent.click(getByTitle('Stop'));

		expect(host.start).toHaveBeenCalledWith(savedEncoder({ tls: true }));
		expect(host.stop).toHaveBeenCalledWith('main');
	});

	it('says why an encoder did not start', async () => {
		const { findByTitle, host, findByText } = await renderWith(savedEncoder());
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });

		await fireEvent.click(await findByTitle('Start'));

		expect(
			await findByText('Streamline runs at most 16 encoders. Stop one to start another.')
		).toBeInTheDocument();
	});

	it('only deletes a stopped encoder, and asks first', async () => {
		const { findByTitle, host, statuses, getByTitle, getByRole } = await renderWith(savedEncoder());
		statuses.set('main', liveStatus());
		flushSync();
		expect(await findByTitle('Stop the encoder to delete it')).toBeDisabled();

		statuses.set('main', liveStatus({ state: 'stopped' }));
		flushSync();
		await fireEvent.click(getByTitle('Delete'));
		const dialog = getByRole('dialog');
		expect(within(dialog).getByText('Delete Main stream?')).toBeInTheDocument();
		host.list.mockResolvedValueOnce([]);
		await fireEvent.click(within(dialog).getByText('Delete'));

		expect(host.remove).toHaveBeenCalledWith('main');
		await waitFor(() => expect(host.list).toHaveBeenCalledTimes(2));
	});

	it('opens the modal to add an encoder and lists again when it closes', async () => {
		const { findByTitle, host, getByRole, getByText } = await renderWith();

		await fireEvent.click(await findByTitle('Add encoder'));
		expect(within(getByRole('dialog')).getByText('New encoder')).toBeInTheDocument();
		await fireEvent.click(getByText('Cancel'));

		await waitFor(() => expect(host.list).toHaveBeenCalledTimes(2));
	});

	it('tells the modal that the encoder it edits is running', async () => {
		const { findByTitle, statuses, getByText } = await renderWith(savedEncoder());
		statuses.set('main', liveStatus());
		flushSync();

		await fireEvent.click(await findByTitle('Edit'));

		expect(
			getByText('This encoder is running. The changes apply the next time it starts.')
		).toBeInTheDocument();
	});
});
