import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, waitFor, within } from '@testing-library/svelte';
import { flushSync } from 'svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

import type { ShowToast } from '@streamline/components';
import Encoders from './Encoders.svelte';
import { EncodersState } from './encoders-state.svelte';
import { fakeHost, fieldInput, liveStatus, places, savedEncoder } from './fake-host';
import type { EncoderFailure, EncoderStatus, SavedEncoder } from './types';

const noToast: ShowToast = () => () => {};
/** The server of `savedEncoder`. */
const SERVER = { host: 'radio.example', port: 8000, tls: false };

async function renderWith(...saved: ReturnType<typeof savedEncoder>[]) {
	const fake = fakeHost(saved);
	const view = render(Encoders, {
		encodersState: new EncodersState(fake.host),
		showToast: noToast
	});
	await waitFor(() => expect(fake.host.list).toHaveBeenCalled());
	return { ...fake, ...view };
}

describe('Encoders', () => {
	it('says there are none yet, once the host has said so', async () => {
		const { host } = fakeHost();
		let list!: (encoders: SavedEncoder[]) => void;
		host.list.mockReturnValueOnce(new Promise((resolve) => (list = resolve)));
		const encodersState = new EncodersState(host);
		const { findByText, queryByText } = render(Encoders, { encodersState, showToast: noToast });
		expect(queryByText('No encoders yet')).not.toBeInTheDocument();

		list([]);

		expect(await findByText('No encoders yet')).toBeInTheDocument();
	});

	it('lists each encoder with its format, off until it starts', async () => {
		const { findByText, getByText } = await renderWith(savedEncoder({ channels: 1 }));

		expect(await findByText('Main stream')).toBeInTheDocument();
		expect(getByText('MP3 · 128 kbps · 44.1 kHz · Mono')).toBeInTheDocument();
		expect(getByText('Off')).toBeInTheDocument();
	});

	it('keeps the server address off the card, and gives it and the format in the tooltip of the name', async () => {
		const { findByText, queryByText } = await renderWith(savedEncoder());

		expect(await findByText('Main stream')).toHaveAttribute(
			'title',
			'MP3 · 128 kbps · 44.1 kHz · Stereo\nradio.example:8000/live'
		);
		expect(queryByText(/radio\.example/)).not.toBeInTheDocument();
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

		statuses.set('main', {
			state: 'live',
			lastError: null,
			hasBeenLive: true,
			bitrateKbps: 128
		});
		flushSync();

		expect(getByText('00:00:00')).toBeInTheDocument();
		expect(getByText('0 B')).toBeInTheDocument();
		expect(getByText('0.0 s')).toBeInTheDocument();
		expect(queryByText(/NaN/)).not.toBeInTheDocument();
	});

	it('keeps the format in view while an encoder connects, as it has no counts yet', async () => {
		const { findByText, statuses, getByText, queryByText } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set('main', {
			state: 'connecting',
			lastError: null,
			hasBeenLive: false,
			bitrateKbps: 128
		});
		flushSync();

		expect(getByText('Connecting')).toBeInTheDocument();
		expect(getByText('MP3 · 128 kbps · 44.1 kHz · Stereo')).toBeInTheDocument();
		expect(queryByText('Time')).not.toBeInTheDocument();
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

	it('says the certificate stopped the encoder, and not just that the secure connection failed', async () => {
		const { findByText, statuses, getByText, queryByText } = await renderWith(
			savedEncoder({ tls: true })
		);
		await findByText('Main stream');

		statuses.set('main', liveStatus({ state: 'failed', lastError: 'certificate' }));
		flushSync();

		expect(getByText('Failed')).toBeInTheDocument();
		expect(
			getByText("The server's certificate couldn't be verified. The encoder has stopped.")
		).toBeInTheDocument();
		expect(queryByText('The secure connection to the server failed.')).not.toBeInTheDocument();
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

	it('lets the text of the error be selected', async () => {
		const { findByText, statuses } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set('main', liveStatus({ state: 'reconnecting', lastError: 'network' }));
		flushSync();

		expect(await findByText("Can't reach the server.")).toHaveClass('select-text');
	});

	it('says the server still holds the old connection when a stream that was live finds its mount taken', async () => {
		const { findByText, statuses, getByText, queryByText } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set(
			'main',
			liveStatus({ state: 'reconnecting', lastError: 'mountInUse', hasBeenLive: true })
		);
		flushSync();

		expect(getByText('Reconnecting')).toBeInTheDocument();
		expect(
			getByText('The server still holds the old connection. Trying again.')
		).toBeInTheDocument();
		expect(queryByText('Another source is already on this mount.')).not.toBeInTheDocument();
	});

	it('says another source is on the mount when a stream that never was live finds it taken', async () => {
		const { findByText, statuses, getByText, queryByText } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set(
			'main',
			liveStatus({ state: 'reconnecting', lastError: 'mountInUse', hasBeenLive: false })
		);
		flushSync();

		expect(getByText('Another source is already on this mount.')).toBeInTheDocument();
		expect(
			queryByText('The server still holds the old connection. Trying again.')
		).not.toBeInTheDocument();
	});

	it('only changes the text of the mount being in use, and only while reconnecting after it was live', async () => {
		const { findByText, statuses, getByText } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set(
			'main',
			liveStatus({ state: 'reconnecting', lastError: 'network', hasBeenLive: true })
		);
		flushSync();

		expect(getByText("Can't reach the server.")).toBeInTheDocument();
	});

	it('starts an encoder by its id, and stops a running one', async () => {
		const { findByTitle, host, statuses, getByTitle } = await renderWith(
			savedEncoder({ tls: true })
		);

		await fireEvent.click(await findByTitle('Start'));
		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();
		await fireEvent.click(getByTitle('Stop'));

		expect(host.start).toHaveBeenCalledWith('main', undefined);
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

	it('asks to delete with the focus on Cancel, and gives it back to the Delete button', async () => {
		const { findByTitle, getByRole, queryByRole, host } = await renderWith(savedEncoder());
		const button = await findByTitle('Delete');
		button.focus();

		await fireEvent.click(button);
		expect(within(getByRole('dialog')).getByRole('button', { name: 'Cancel' })).toHaveFocus();
		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(queryByRole('dialog')).not.toBeInTheDocument();
		expect(button).toHaveFocus();
		expect(host.remove).not.toHaveBeenCalled();
	});

	it('can not delete an encoder that another window starts while it asks, until that stops', async () => {
		const { findByTitle, getByRole, statuses } = await renderWith(savedEncoder());
		await fireEvent.click(await findByTitle('Delete'));
		const question = within(getByRole('dialog'));
		const deleteButton = question.getByRole('button', { name: 'Delete' });
		const message = question.getByRole('status');
		expect(deleteButton).toBeEnabled();
		expect(message).toHaveTextContent('');

		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();
		expect(deleteButton).toBeDisabled();
		expect(message).toHaveTextContent('Stop the encoder to delete it');

		statuses.set('main', liveStatus({ state: 'stopped' }));
		flushSync();
		expect(deleteButton).toBeEnabled();
		expect(message).toHaveTextContent('');
	});

	it('gives the focus back to the button that opened the encoder dialog', async () => {
		const { findByTitle, queryByRole } = await renderWith();
		const button = await findByTitle('Add encoder');
		button.focus();

		await fireEvent.click(button);
		expect(button).not.toHaveFocus();
		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(queryByRole('dialog')).not.toBeInTheDocument();
		expect(button).toHaveFocus();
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
			getByText('This encoder is running. Saving restarts it with the changes.')
		).toBeInTheDocument();
	});

	it('restarts a running encoder with the saved config once its new password is stored', async () => {
		const { findByTitle, host, statuses, getByText, getByRole } = await renderWith(
			savedEncoder({ username: 'source' })
		);
		statuses.set('main', liveStatus());
		flushSync();
		await fireEvent.click(await findByTitle('Edit'));

		await fireEvent.input(fieldInput(getByRole('dialog'), 'Mount'), {
			target: { value: '/changed' }
		});
		await fireEvent.input(fieldInput(getByRole('dialog'), 'Password'), {
			target: { value: 'hackme' }
		});
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.start).toHaveBeenCalledExactlyOnceWith('main', undefined));
		expect(host.save).toHaveBeenCalledExactlyOnceWith(
			savedEncoder({ username: 'source', mount: '/changed' })
		);
		expect(host.storePassword).toHaveBeenCalledWith('main', SERVER, 'hackme');
		expect(host.save.mock.invocationCallOrder[0]).toBeLessThan(
			host.storePassword.mock.invocationCallOrder[0]
		);
		expect(host.storePassword.mock.invocationCallOrder[0]).toBeLessThan(
			host.start.mock.invocationCallOrder[0]
		);
		expect(host.stop).not.toHaveBeenCalled();
	});

	it('restarts a running encoder with a new password that is only kept in memory when the keychain refuses it', async () => {
		const { findByTitle, host, statuses, getByText, getByRole } = await renderWith(
			savedEncoder({ username: 'source' })
		);
		statuses.set('main', liveStatus());
		flushSync();
		host.storePassword.mockRejectedValueOnce({ kind: 'keychain', message: 'denied' });
		await fireEvent.click(await findByTitle('Edit'));

		await fireEvent.input(fieldInput(getByRole('dialog'), 'Password'), {
			target: { value: 'hackme' }
		});
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.start).toHaveBeenCalledExactlyOnceWith('main', undefined));
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('main', SERVER, 'hackme');
		expect(host.save.mock.invocationCallOrder[0]).toBeLessThan(
			host.keepPasswordInMemory.mock.invocationCallOrder[0]
		);
		expect(host.keepPasswordInMemory.mock.invocationCallOrder[0]).toBeLessThan(
			host.start.mock.invocationCallOrder[0]
		);
	});

	it('restarts a running encoder with its new password in memory when the keychain question is cancelled', async () => {
		const { findByTitle, host, statuses, getByText, getByRole, findByText, getAllByText } =
			await renderWith(savedEncoder({ username: 'source' }));
		statuses.set('main', liveStatus());
		flushSync();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		await fireEvent.click(await findByTitle('Edit'));

		await fireEvent.input(fieldInput(getByRole('dialog'), 'Password'), {
			target: { value: 'hackme' }
		});
		await fireEvent.click(getByText('Save'));
		await findByText('There is no keychain');
		await fireEvent.click(getAllByText('Cancel')[1]);

		await waitFor(() => expect(host.start).toHaveBeenCalledOnce());
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('main', SERVER, 'hackme');
		expect(host.keepPasswordInMemory.mock.invocationCallOrder[0]).toBeLessThan(
			host.start.mock.invocationCallOrder[0]
		);
	});

	it('restarts an encoder that is still reconnecting', async () => {
		const { findByTitle, host, statuses, getByText } = await renderWith(
			savedEncoder({ username: 'source' })
		);
		statuses.set('main', liveStatus({ state: 'reconnecting', lastError: 'auth' }));
		flushSync();
		await fireEvent.click(await findByTitle('Edit'));

		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.start).toHaveBeenCalledExactlyOnceWith('main', undefined));
	});

	it.each(['stopped', 'failed'] as const)(
		'does not start a %s encoder when it is saved',
		async (state) => {
			const { findByTitle, host, statuses, getByText } = await renderWith(savedEncoder());
			statuses.set('main', liveStatus({ state }));
			flushSync();
			await fireEvent.click(await findByTitle('Edit'));

			await fireEvent.click(getByText('Save'));

			await waitFor(() => expect(host.list).toHaveBeenCalledTimes(2));
			expect(host.save).toHaveBeenCalledOnce();
			expect(host.start).not.toHaveBeenCalled();
		}
	);

	it('does not start an encoder that is added', async () => {
		const { findByTitle, host, getByText, getByRole } = await renderWith();
		await fireEvent.click(await findByTitle('Add encoder'));

		await fireEvent.input(fieldInput(getByRole('dialog'), 'Name'), { target: { value: 'New' } });
		await fireEvent.input(fieldInput(getByRole('dialog'), 'Host'), {
			target: { value: 'radio.example' }
		});
		await fireEvent.input(fieldInput(getByRole('dialog'), 'Password'), {
			target: { value: 'hackme' }
		});
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.list).toHaveBeenCalledTimes(2));
		expect(host.start).not.toHaveBeenCalled();
	});

	it('does not restart an encoder when the save is refused', async () => {
		const { findByTitle, host, statuses, getByText, findByText } = await renderWith(savedEncoder());
		statuses.set('main', liveStatus());
		flushSync();
		host.save.mockRejectedValueOnce({ kind: 'failed', message: 'disk full' });
		await fireEvent.click(await findByTitle('Edit'));

		await fireEvent.click(getByText('Save'));

		expect(await findByText("Streamline couldn't save the encoder.")).toBeInTheDocument();
		expect(host.start).not.toHaveBeenCalled();
	});

	it('says on the card why the restart did not start', async () => {
		const { findByTitle, host, statuses, getByText, findByText } = await renderWith(savedEncoder());
		statuses.set('main', liveStatus());
		flushSync();
		host.start.mockRejectedValueOnce({ kind: 'noEngine' });
		await fireEvent.click(await findByTitle('Edit'));

		await fireEvent.click(getByText('Save'));

		expect(
			await findByText('Streamline runs without audio, so no encoder can start.')
		).toBeInTheDocument();
	});
});

describe('the layout of the Encoders window', () => {
	const ALL_FAILURES: EncoderFailure[] = [
		'auth',
		'forbidden',
		'mountNotFound',
		'mountInUse',
		'serverFull',
		'network',
		'certificate',
		'tls',
		'protocol',
		'noPassword',
		'codec',
		'aacMissing',
		'aacBlocked',
		'aacFailed'
	];

	function find(container: HTMLElement, selector: string): HTMLElement {
		const element = container.querySelector<HTMLElement>(selector);
		if (!element) throw new Error(`nothing matches ${selector}`);
		return element;
	}

	const slot = (container: HTMLElement, name: string) =>
		find(container, `[data-encoder-id="main"] [data-slot="${name}"]`);

	async function renderTwo() {
		const view = await renderWith(
			savedEncoder(),
			savedEncoder({ encoderId: 'second', name: 'Second' })
		);
		await view.findByText('Second');
		return view;
	}

	it('gives every card one slot under its name for the counts, the message or the format, from the start', async () => {
		const { container } = await renderTwo();
		const card = places(find(container, '[data-encoder-id="main"]'));

		expect(card).toEqual(expect.arrayContaining([expect.stringMatching(/^slot detail /)]));
		expect(card.filter((place) => place.startsWith('slot '))).toHaveLength(2);
	});

	it('fills the one slot with the message first, then the counts, then the format', async () => {
		const { container, statuses } = await renderTwo();
		const detail = () => slot(container, 'detail').textContent?.replace(/\s+/g, ' ').trim();
		expect(detail()).toBe('MP3 · 128 kbps · 44.1 kHz · Stereo');

		statuses.set('main', liveStatus());
		flushSync();
		expect(detail()).toMatch(/^Time 01:02:05\s*Data 1\.5 KB\s*Listeners –\s*Dropped 0\.5 s$/);
		statuses.set('main', liveStatus({ state: 'reconnecting', lastError: 'network' }));
		flushSync();
		expect(detail()).toBe("Can't reach the server.");
		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();
		expect(detail()).toBe('MP3 · 128 kbps · 44.1 kHz · Stereo');
		statuses.set('main', liveStatus({ state: 'failed', lastError: 'auth' }));
		flushSync();
		expect(detail()).toBe('The server refused the user name or password.');
		statuses.set('main', liveStatus({ state: 'stopped', lastError: 'auth' }));
		flushSync();
		expect(detail()).toBe('MP3 · 128 kbps · 44.1 kHz · Stereo');
	});

	it('moves no control or slot of any card while an encoder starts, reconnects, fails and stops', async () => {
		const { container, statuses } = await renderTwo();
		const list = find(container, 'ul');
		const off = places(list);
		const steps: Array<EncoderStatus | undefined> = [
			{ state: 'connecting', lastError: null, hasBeenLive: false, bitrateKbps: 128 },
			liveStatus(),
			liveStatus({ state: 'reconnecting', lastError: 'network' }),
			liveStatus({ state: 'reconnecting', lastError: 'mountInUse' }),
			liveStatus({ state: 'live', lastError: 'mountInUse' }),
			liveStatus({ state: 'failed', lastError: 'auth' }),
			liveStatus({ state: 'stopped', lastError: 'auth' }),
			undefined
		];

		for (const step of steps) {
			if (step) statuses.set('main', step);
			else statuses.delete('main');
			flushSync();

			expect(places(list), JSON.stringify(step)).toEqual(off);
		}
	});

	it('moves nothing when the counts get longer than they ever were', async () => {
		const { container, statuses } = await renderTwo();
		const list = find(container, 'ul');
		statuses.set('main', liveStatus());
		flushSync();
		const short = places(list);

		statuses.set(
			'main',
			liveStatus({
				secondsEncoded: 360_000,
				bytes: 1100 * 1024 ** 3,
				listeners: 123_456,
				dropoutsPcm: 48_000 * 12_345
			})
		);
		flushSync();

		expect(places(list)).toEqual(short);
		expect(slot(container, 'detail')).toHaveAttribute(
			'title',
			expect.stringContaining('100:00:00')
		);
		expect(slot(container, 'detail')).toHaveAttribute('title', expect.stringContaining('123456'));
	});

	it.each(ALL_FAILURES)(
		'keeps the full text of the %s message readable and in its slot',
		async (failure) => {
			const { container, statuses } = await renderTwo();
			const list = find(container, 'ul');
			const off = places(list);

			statuses.set('main', liveStatus({ state: 'failed', lastError: failure }));
			flushSync();

			const message = slot(container, 'detail');
			expect(message.textContent?.trim()).not.toBe('');
			expect(message).toHaveAttribute('title', message.textContent?.trim());
			expect(places(list)).toEqual(off);
		}
	);

	it('shows why an encoder did not start in the slot of the card, and clears it there', async () => {
		const { container, host, findAllByTitle, statuses } = await renderTwo();
		const list = find(container, 'ul');
		const off = places(list);
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });

		await fireEvent.click((await findAllByTitle('Start'))[0]);
		await waitFor(() =>
			expect(slot(container, 'detail')).toHaveTextContent('Streamline runs at most 16 encoders.')
		);
		expect(places(list)).toEqual(off);
		await fireEvent.click((await findAllByTitle('Start'))[0]);
		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();

		expect(slot(container, 'detail')).not.toHaveTextContent('Streamline runs at most 16 encoders.');
		expect(places(list)).toEqual(off);
	});

	it('moves nothing in the header when the live count comes, grows and goes', async () => {
		const { container, statuses } = await renderTwo();
		const header = find(container, 'ul').previousElementSibling as HTMLElement;
		const none = places(header);

		statuses.set('main', liveStatus());
		flushSync();
		expect(places(header)).toEqual(none);
		statuses.set('second', liveStatus());
		flushSync();
		expect(places(header)).toEqual(none);
		statuses.delete('main');
		statuses.delete('second');
		flushSync();

		expect(places(header)).toEqual(none);
	});
});

describe('the level meter of the Encoders window', () => {
	const meter = (container: HTMLElement) =>
		within(container).getByRole('meter', { name: 'Input level' });

	it('is a stereo meter named for the sound that comes in, silent until there is some', async () => {
		const { container } = await renderWith();

		expect(meter(container)).toHaveAttribute('aria-valuenow', '-60');
		expect(container.querySelectorAll('[role="meter"] [data-channel]')).toHaveLength(2);
	});

	it('follows the master level of the host with every encoder off', async () => {
		const { container, levels } = await renderWith(savedEncoder());

		levels.set('master', [0.5, 0.1]);
		flushSync();
		expect(meter(container)).toHaveAttribute('aria-valuenow', '-6');
		levels.set('master', [0, 0]);
		flushSync();

		expect(meter(container)).toHaveAttribute('aria-valuenow', '-60');
	});

	it('follows it just the same with an encoder on', async () => {
		const { container, levels, statuses, findByText } = await renderWith(savedEncoder());
		await findByText('Main stream');
		statuses.set('main', liveStatus());
		levels.set('master', [0.1, 0.5]);
		flushSync();

		expect(meter(container)).toHaveAttribute('aria-valuenow', '-6');
	});

	it('moves nothing in the header or the cards when the sound comes and goes', async () => {
		const { container, levels, findByText } = await renderWith(savedEncoder());
		await findByText('Main stream');
		const silent = places(container);

		levels.set('master', [1, 0.3]);
		flushSync();
		expect(places(container)).toEqual(silent);
		levels.set('master', [0, 0]);
		flushSync();

		expect(places(container)).toEqual(silent);
	});
});

const NO_PASSWORD = { kind: 'noPassword' };

/** The host answers like the app does without a stored password: only a start with one goes through. */
function withoutStoredPassword(host: ReturnType<typeof fakeHost>['host']) {
	host.start.mockImplementation(async (_config, entered) => {
		if (entered === undefined) throw NO_PASSWORD;
		return true;
	});
}

describe('the password an encoder needs at its start', () => {
	async function renderAsking(...saved: SavedEncoder[]) {
		const fake = fakeHost(saved.length > 0 ? saved : [savedEncoder()]);
		withoutStoredPassword(fake.host);
		const encodersState = new EncodersState(fake.host);
		const showToast = vi.fn<ShowToast>(() => () => {});
		const view = render(Encoders, { encodersState, showToast });
		const start = (await view.findAllByTitle('Start'))[0];
		start.focus();
		await fireEvent.click(start);
		const dialog = await view.findByRole('dialog');
		return { ...fake, ...view, encodersState, showToast, start, dialog };
	}
	const enter = (dialog: HTMLElement, password: string) =>
		fireEvent.input(fieldInput(dialog, 'Password'), { target: { value: password } });
	const pressIn = (dialog: HTMLElement, name: string) =>
		fireEvent.click(within(dialog).getByRole('button', { name }));

	it('asks for it, with the focus in a field that hides it, and moves nothing', async () => {
		const { host, statuses, findByTitle, findByRole, container } = await renderWith(savedEncoder());
		withoutStoredPassword(host);
		const start = await findByTitle('Start');
		const list = container.querySelector('ul') as HTMLElement;
		const before = places(list);

		await fireEvent.click(start);
		statuses.set('main', liveStatus({ state: 'stopped', lastError: 'noPassword' }));
		flushSync();

		const dialog = await findByRole('dialog', { name: 'Password for Main stream' });
		expect(fieldInput(dialog, 'Password')).toHaveFocus();
		expect(fieldInput(dialog, 'Password')).toHaveAttribute('type', 'password');
		expect(places(list)).toEqual(before);
	});

	it('starts with what the user enters, and stores it nowhere', async () => {
		const { host, dialog, queryByRole, start, showToast } = await renderAsking();

		await enter(dialog, 'hackme');
		await pressIn(dialog, 'Start');

		await waitFor(() => expect(queryByRole('dialog')).not.toBeInTheDocument());
		expect(host.start).toHaveBeenLastCalledWith('main', {
			password: 'hackme',
			server: SERVER,
			remember: false
		});
		expect(host.storePassword).not.toHaveBeenCalled();
		expect(host.keepPasswordInMemory).not.toHaveBeenCalled();
		expect(showToast).not.toHaveBeenCalled();
		expect(start).toHaveFocus();
	});

	it('starts with Enter in the field', async () => {
		const { host, dialog, queryByRole } = await renderAsking();
		await enter(dialog, 'hackme');

		await fireEvent.submit(fieldInput(dialog, 'Password').form as HTMLFormElement);

		await waitFor(() => expect(queryByRole('dialog')).not.toBeInTheDocument());
		expect(host.start).toHaveBeenLastCalledWith('main', {
			password: 'hackme',
			server: SERVER,
			remember: false
		});
	});

	it('has the host remember it until the app quits when the user ticks that, which is off at first', async () => {
		const { host, dialog, queryByRole, findByRole, start } = await renderAsking();
		const remember = (inDialog: HTMLElement) =>
			within(inDialog).getByRole('checkbox', { name: 'Remember until Streamline quits' });
		expect(remember(dialog)).not.toBeChecked();
		await enter(dialog, 'hackme');

		await fireEvent.click(remember(dialog));
		await pressIn(dialog, 'Start');

		await waitFor(() => expect(queryByRole('dialog')).not.toBeInTheDocument());
		expect(host.start).toHaveBeenLastCalledWith('main', {
			password: 'hackme',
			server: SERVER,
			remember: true
		});
		await fireEvent.click(start);
		expect(remember(await findByRole('dialog'))).not.toBeChecked();
	});

	it('does not claim that no password is stored, as the keychain may be locked', async () => {
		const { dialog } = await renderAsking();

		expect(dialog).toHaveTextContent(
			"Streamline needs the source password to start this encoder. What you enter isn't stored."
		);
	});

	it('names the server that gets the password', async () => {
		const { dialog } = await renderAsking(
			savedEncoder({ host: 'secure.example', port: 8443, tls: true })
		);

		expect(within(dialog).getByText('https://secure.example:8443')).toBeInTheDocument();
	});

	it('asks again when the host knows another server than the one the user was shown', async () => {
		const { host, dialog, findByText } = await renderAsking();
		host.start.mockRejectedValueOnce(NO_PASSWORD);
		host.list.mockResolvedValueOnce([savedEncoder({ port: 8001 })]);

		await enter(dialog, 'hackme');
		await pressIn(dialog, 'Start');

		expect(await findByText('The server changed. Enter its password.')).toBeInTheDocument();
		expect(within(dialog).getByText('http://radio.example:8001')).toBeInTheDocument();
		expect(fieldInput(dialog, 'Password')).toHaveValue('');
	});

	it('does not start without one, says so in place and puts the focus in the field', async () => {
		const { host, dialog } = await renderAsking();
		const before = places(dialog);
		within(dialog).getByRole('button', { name: 'Start' }).focus();

		await pressIn(dialog, 'Start');

		expect(within(dialog).getByText('Enter the source password.')).toBeInTheDocument();
		expect(fieldInput(dialog, 'Password')).toHaveFocus();
		expect(places(dialog)).toEqual(before);
		expect(host.start).toHaveBeenCalledOnce();
	});

	it('stays open for one that the host can not use, like one that is too long', async () => {
		const { host, dialog, findByText } = await renderAsking();
		host.start.mockRejectedValueOnce(NO_PASSWORD);

		await enter(dialog, 'h'.repeat(1025));
		await pressIn(dialog, 'Start');

		expect(await findByText("Streamline can't use this value.")).toBeInTheDocument();
		expect(dialog).toBeInTheDocument();
	});

	it('leaves the encoder off when the user cancels, and says why', async () => {
		const { host, dialog, queryByRole, showToast, start } = await renderAsking();

		await enter(dialog, 'hackme');
		await pressIn(dialog, 'Cancel');

		expect(queryByRole('dialog')).not.toBeInTheDocument();
		expect(host.start).toHaveBeenCalledOnce();
		expect(showToast).toHaveBeenCalledExactlyOnceWith({
			kind: 'info',
			text: "Main stream didn't start. It needs the source password."
		});
		expect(start).toHaveFocus();
	});

	it('takes Escape as a cancel, and asks again at the next start', async () => {
		const { dialog, queryByRole, findByRole, showToast, start } = await renderAsking();
		await enter(dialog, 'hackme');

		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(queryByRole('dialog')).not.toBeInTheDocument();
		expect(showToast).toHaveBeenCalledOnce();
		await fireEvent.click(start);

		expect(fieldInput(await findByRole('dialog'), 'Password')).toHaveValue('');
	});

	it('can not be cancelled any more once the encoder is starting', async () => {
		const { host, dialog, queryByRole, showToast } = await renderAsking();
		let answer!: () => void;
		host.start.mockReturnValueOnce(
			new Promise<boolean>((resolve) => (answer = () => resolve(true)))
		);
		await enter(dialog, 'hackme');
		await pressIn(dialog, 'Start');

		await pressIn(dialog, 'Cancel');
		await pressIn(dialog, 'Start');
		expect(dialog).toBeInTheDocument();
		answer();

		await waitFor(() => expect(queryByRole('dialog')).not.toBeInTheDocument());
		expect(host.start).toHaveBeenCalledTimes(2);
		expect(showToast).not.toHaveBeenCalled();
	});

	it('says on the card that the password is needed, also for a start that no window asked for', async () => {
		const { statuses, findByText, getByText, queryByRole } = await renderWith(savedEncoder());
		await findByText('Main stream');

		statuses.set('main', liveStatus({ state: 'stopped', lastError: 'noPassword' }));
		flushSync();

		expect(getByText('Stopped')).toBeInTheDocument();
		expect(
			getByText('The encoder needs its password. Press Start to enter it.')
		).toBeInTheDocument();
		expect(queryByRole('dialog')).not.toBeInTheDocument();
	});

	it('asks again after the server refused what was entered', async () => {
		const { statuses, dialog, queryByRole, findByRole, getByText, getByTitle } =
			await renderAsking();
		await enter(dialog, 'wrong');
		await pressIn(dialog, 'Start');
		await waitFor(() => expect(queryByRole('dialog')).not.toBeInTheDocument());

		statuses.set('main', liveStatus({ state: 'failed', lastError: 'auth' }));
		flushSync();
		expect(getByText('The server refused the user name or password.')).toBeInTheDocument();
		expect(queryByRole('dialog')).not.toBeInTheDocument();
		await fireEvent.click(getByTitle('Start'));

		expect(await findByRole('dialog')).toBeInTheDocument();
	});

	it('closes and says on the card why the encoder did not start for another reason', async () => {
		const { host, dialog, queryByRole, findByText } = await renderAsking();
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });

		await enter(dialog, 'hackme');
		await pressIn(dialog, 'Start');

		expect(
			await findByText('Streamline runs at most 16 encoders. Stop one to start another.')
		).toBeInTheDocument();
		expect(queryByRole('dialog')).not.toBeInTheDocument();
	});

	it('asks when the restart after an edit finds no password', async () => {
		const { host, statuses, findByTitle, getByText, findByRole } = await renderWith(savedEncoder());
		withoutStoredPassword(host);
		statuses.set('main', liveStatus());
		flushSync();
		await fireEvent.click(await findByTitle('Edit'));

		await fireEvent.click(getByText('Save'));

		expect(await findByRole('dialog', { name: 'Password for Main stream' })).toBeInTheDocument();
	});

	it('leaves a dialog that opened meanwhile alone', async () => {
		const { host, findAllByTitle, getAllByTitle, getAllByRole, getByRole } = await renderWith(
			savedEncoder(),
			savedEncoder({ encoderId: 'second', name: 'Second' })
		);
		let refuse!: () => void;
		host.start.mockReturnValueOnce(
			new Promise((_, reject) => (refuse = () => reject(NO_PASSWORD)))
		);
		await fireEvent.click((await findAllByTitle('Start'))[0]);
		await fireEvent.click(getAllByTitle('Edit')[1]);

		refuse();
		await waitFor(() => expect(host.start).toHaveBeenCalledOnce());
		await new Promise((resolve) => setTimeout(resolve));

		expect(getAllByRole('dialog')).toHaveLength(1);
		expect(within(getByRole('dialog')).getByText('Edit encoder')).toBeInTheDocument();
	});
});

describe('two Encoders windows on one state', () => {
	const DELETED_TEXT = 'Main stream was deleted. The edit is closed.';

	/** The host keeps its list in `saved`, and answers with a copy of it each time. */
	async function renderWindows(...initial: SavedEncoder[]) {
		const saved = [...initial];
		const fake = fakeHost();
		fake.host.list.mockImplementation(async () => [...saved]);
		fake.host.save.mockImplementation(async (encoder) => {
			const index = saved.findIndex(({ encoderId }) => encoderId === encoder.encoderId);
			if (index === -1) saved.push(encoder);
			else saved[index] = encoder;
			return null;
		});
		fake.host.remove.mockImplementation(async (encoderId) => {
			saved.splice(
				saved.findIndex((encoder) => encoder.encoderId === encoderId),
				1
			);
			return null;
		});
		const state = new EncodersState(fake.host);
		const windows = [0, 1].map(() => {
			const showToast = vi.fn<ShowToast>(() => () => {});
			const { container } = render(Encoders, { encodersState: state, showToast });
			return { container, ui: within(container), showToast };
		});
		await waitFor(() => expect(fake.host.list).toHaveBeenCalledTimes(2));
		return { ...fake, saved, state, windows: windows as [Window, Window] };
	}
	type Window = {
		container: HTMLElement;
		ui: ReturnType<typeof within>;
		showToast: ReturnType<typeof vi.fn<ShowToast>>;
	};

	it('shows the same encoders in both', async () => {
		const { windows } = await renderWindows(savedEncoder());

		for (const { ui } of windows) expect(await ui.findByText('Main stream')).toBeInTheDocument();
	});

	it('shows an encoder that one window adds in the other', async () => {
		const { windows } = await renderWindows();
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Add encoder'));
		const dialog = first.ui.getByRole('dialog');

		await fireEvent.input(fieldInput(dialog, 'Name'), { target: { value: 'New' } });
		await fireEvent.input(fieldInput(dialog, 'Host'), { target: { value: 'radio.example' } });
		await fireEvent.input(fieldInput(dialog, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(first.ui.getByText('Save'));

		expect(await first.ui.findByText('New')).toBeInTheDocument();
		expect(await second.ui.findByText('New')).toBeInTheDocument();
		expect(second.ui.queryByText('No encoders yet')).not.toBeInTheDocument();
	});

	it('shows an edit that one window saves in the other', async () => {
		const { windows } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Edit'));

		await fireEvent.input(fieldInput(first.ui.getByRole('dialog'), 'Name'), {
			target: { value: 'Renamed' }
		});
		await fireEvent.click(first.ui.getByText('Save'));

		expect(await second.ui.findByText('Renamed')).toBeInTheDocument();
		expect(second.ui.queryByText('Main stream')).not.toBeInTheDocument();
	});

	it('removes an encoder that one window deletes from the other', async () => {
		const { windows, host } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Delete'));

		await fireEvent.click(within(first.ui.getByRole('dialog')).getByText('Delete'));

		await waitFor(() => expect(second.ui.queryByText('Main stream')).not.toBeInTheDocument());
		expect(host.remove).toHaveBeenCalledExactlyOnceWith('main');
		expect(second.ui.getByText('No encoders yet')).toBeInTheDocument();
	});

	it('shows in both that an encoder started in one window runs, and stops from the other', async () => {
		const { windows, host, statuses } = await renderWindows(savedEncoder());
		const [first, second] = windows;

		await fireEvent.click(await first.ui.findByTitle('Start'));
		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();
		expect(first.ui.getByText('Connecting')).toBeInTheDocument();
		expect(second.ui.getByText('Connecting')).toBeInTheDocument();
		await fireEvent.click(second.ui.getByTitle('Stop'));
		statuses.set('main', liveStatus({ state: 'stopped' }));
		flushSync();

		expect(host.start).toHaveBeenCalledOnce();
		expect(host.stop).toHaveBeenCalledExactlyOnceWith('main');
		expect(first.ui.getByText('Stopped')).toBeInTheDocument();
		expect(second.ui.getByText('Stopped')).toBeInTheDocument();
	});

	it('shows why an encoder did not start in both windows, and clears it in both when it starts again', async () => {
		const { windows, host, statuses } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });
		const text = 'Streamline runs at most 16 encoders. Stop one to start another.';

		await fireEvent.click(await first.ui.findByTitle('Start'));
		expect(await first.ui.findByText(text)).toBeInTheDocument();
		expect(await second.ui.findByText(text)).toBeInTheDocument();
		await fireEvent.click(second.ui.getByTitle('Start'));
		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();

		expect(first.ui.queryByText(text)).not.toBeInTheDocument();
		expect(second.ui.queryByText(text)).not.toBeInTheDocument();
	});

	it('clears why an encoder did not start in both windows when one stops it', async () => {
		const { windows, host, statuses } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		host.start.mockRejectedValueOnce({ kind: 'noEngine' });
		const text = 'Streamline runs without audio, so no encoder can start.';
		await fireEvent.click(await first.ui.findByTitle('Start'));
		expect(await second.ui.findByText(text)).toBeInTheDocument();
		statuses.set('main', liveStatus({ state: 'connecting' }));
		flushSync();
		await fireEvent.click(second.ui.getByTitle('Stop'));
		statuses.delete('main');
		flushSync();

		expect(first.ui.queryByText(text)).not.toBeInTheDocument();
		expect(second.ui.queryByText(text)).not.toBeInTheDocument();
	});

	it('moves nothing in the other window when an encoder starts, fails and stops in one', async () => {
		const { windows, host, statuses } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		await first.ui.findByText('Main stream');
		const list = second.container.querySelector('ul') as HTMLElement;
		const off = places(list);
		host.start.mockRejectedValueOnce({ kind: 'tooMany', max: 16 });

		await fireEvent.click(first.ui.getByTitle('Start'));
		await second.ui.findByText('Streamline runs at most 16 encoders. Stop one to start another.');
		expect(places(list)).toEqual(off);
		statuses.set('main', liveStatus());
		flushSync();
		expect(places(list)).toEqual(off);
		statuses.set('main', liveStatus({ state: 'failed', lastError: 'auth' }));
		flushSync();
		expect(places(list)).toEqual(off);
		statuses.delete('main');
		flushSync();

		expect(places(list)).toEqual(off);
	});

	it('opens a dialog in the window it was asked in only', async () => {
		const { windows } = await renderWindows(savedEncoder());
		const [first, second] = windows;

		await fireEvent.click(await first.ui.findByTitle('Add encoder'));

		expect(first.ui.getByRole('dialog')).toBeInTheDocument();
		expect(second.ui.queryByRole('dialog')).not.toBeInTheDocument();
		await fireEvent.click(first.ui.getByText('Cancel'));
		await fireEvent.click(second.ui.getByTitle('Delete'));
		expect(second.ui.getByRole('dialog')).toBeInTheDocument();
		expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument();
	});

	it('closes the edit of an encoder that another window deleted, and says so in that window only', async () => {
		const { windows, saved, state } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Edit'));
		expect(first.ui.getByRole('dialog')).toBeInTheDocument();

		saved.length = 0;
		await state.reload();

		await waitFor(() => expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument());
		expect(first.showToast).toHaveBeenCalledExactlyOnceWith({
			kind: 'warning',
			text: DELETED_TEXT
		});
		expect(second.showToast).not.toHaveBeenCalled();
	});

	it('leaves the focus in the window that deleted the encoder another window edits', async () => {
		const { windows } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		const edit = await first.ui.findByTitle('Edit');
		edit.focus();
		await fireEvent.click(edit);
		expect(first.container).toContainElement(document.activeElement as HTMLElement);

		await fireEvent.click(second.ui.getByTitle('Delete'));
		await fireEvent.click(within(second.ui.getByRole('dialog')).getByText('Delete'));
		const add = second.ui.getByTitle('Add encoder');
		add.focus();

		await waitFor(() => expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument());
		expect(add).toHaveFocus();
	});

	it('closes the edit of an encoder that the same window is deleting, when the host answers', async () => {
		const { windows, host } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		let answer!: () => void;
		host.remove.mockImplementationOnce(async () => {
			await new Promise<void>((resolve) => (answer = resolve));
			host.list.mockResolvedValue([]);
			return null;
		});
		await fireEvent.click(await first.ui.findByTitle('Delete'));
		await fireEvent.click(within(first.ui.getByRole('dialog')).getByText('Delete'));

		await fireEvent.click(first.ui.getByTitle('Edit'));
		expect(first.ui.getByRole('dialog')).toBeInTheDocument();
		answer();

		await waitFor(() => expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument());
		expect(first.showToast).toHaveBeenCalledExactlyOnceWith({
			kind: 'warning',
			text: DELETED_TEXT
		});
		expect(second.showToast).not.toHaveBeenCalled();
	});

	it('keeps the edit open when another encoder is deleted', async () => {
		const { windows, saved, state } = await renderWindows(
			savedEncoder(),
			savedEncoder({ encoderId: 'second', name: 'Second' })
		);
		const [first] = windows;
		await fireEvent.click((await first.ui.findAllByTitle('Edit'))[0]);

		saved.pop();
		await state.reload();

		await waitFor(() => expect(first.ui.queryByText('Second')).not.toBeInTheDocument());
		expect(first.ui.getByRole('dialog')).toBeInTheDocument();
		expect(first.showToast).not.toHaveBeenCalled();
	});

	it('keeps the dialog for a new encoder open when the list changes', async () => {
		const { windows, saved, state } = await renderWindows(savedEncoder());
		const [first] = windows;
		await fireEvent.click(await first.ui.findByTitle('Add encoder'));

		saved.length = 0;
		await state.reload();

		await waitFor(() => expect(first.ui.queryByText('Main stream')).not.toBeInTheDocument());
		expect(first.ui.getByRole('dialog')).toBeInTheDocument();
		expect(first.showToast).not.toHaveBeenCalled();
	});

	it('asks for the password in the window that started the encoder only', async () => {
		const { windows, host } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first, second] = windows;

		await fireEvent.click(await second.ui.findByTitle('Start'));

		expect(await second.ui.findByRole('dialog')).toBeInTheDocument();
		expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument();
	});

	it('takes one answer for both when both windows ask, and asks only where it is started the next time', async () => {
		const { windows, host } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Start'));
		await first.ui.findByRole('dialog');
		await fireEvent.click(second.ui.getByTitle('Start'));
		const dialog = await second.ui.findByRole('dialog');
		expect(first.ui.getByRole('dialog')).toBeInTheDocument();

		await fireEvent.input(fieldInput(dialog, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Start' }));

		await waitFor(() => expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument());
		expect(second.ui.queryByRole('dialog')).not.toBeInTheDocument();
		expect(host.start).toHaveBeenCalledTimes(3);
		expect(first.showToast).not.toHaveBeenCalled();
		expect(second.showToast).not.toHaveBeenCalled();

		await fireEvent.click(second.ui.getByTitle('Start'));
		expect(await second.ui.findByRole('dialog')).toBeInTheDocument();
		expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument();
	});

	it('keeps asking in one window when the user cancels in the other', async () => {
		const { windows, host } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first, second] = windows;
		for (const { ui } of windows) {
			await fireEvent.click(await ui.findByTitle('Start'));
			await ui.findByRole('dialog');
		}

		await fireEvent.click(within(second.ui.getByRole('dialog')).getByText('Cancel'));

		expect(second.ui.queryByRole('dialog')).not.toBeInTheDocument();
		expect(first.ui.getByRole('dialog')).toBeInTheDocument();
		expect(first.showToast).not.toHaveBeenCalled();
	});

	it('keeps asking, with what the user typed, when a start in the other window is stopped before it got a password', async () => {
		const { windows, host } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Start'));
		const dialog = await first.ui.findByRole('dialog');
		await fireEvent.input(fieldInput(dialog, 'Password'), { target: { value: 'hackme' } });

		host.start.mockResolvedValueOnce(false);
		await fireEvent.click(second.ui.getByTitle('Start'));
		await new Promise((resolve) => setTimeout(resolve));

		expect(first.ui.getByRole('dialog')).toBe(dialog);
		expect(fieldInput(dialog, 'Password')).toHaveValue('hackme');
		expect(second.ui.queryByRole('dialog')).not.toBeInTheDocument();
	});

	it('stops asking when a start in the other window finds a password after all', async () => {
		const { windows, host } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Start'));
		await first.ui.findByRole('dialog');

		host.start.mockResolvedValueOnce(true);
		await fireEvent.click(second.ui.getByTitle('Start'));

		await waitFor(() => expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument());
		expect(first.showToast).not.toHaveBeenCalled();
	});

	it('starts with the edit another window saved while it asked for the password', async () => {
		const { windows, host, state, saved } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first] = windows;
		await fireEvent.click(await first.ui.findByTitle('Start'));
		const dialog = await first.ui.findByRole('dialog');
		await fireEvent.input(fieldInput(dialog, 'Password'), { target: { value: 'hackme' } });
		const edited = savedEncoder({ name: 'Renamed', mount: '/changed' });

		saved[0] = edited;
		await state.reload();
		expect(await first.ui.findByRole('dialog', { name: 'Password for Renamed' })).toBe(dialog);
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Start' }));

		await waitFor(() =>
			expect(host.start).toHaveBeenLastCalledWith('main', {
				password: 'hackme',
				server: SERVER,
				remember: false
			})
		);
	});

	it('does not send what the user typed to a server that another window put in its place', async () => {
		const { windows, host, state, saved } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first] = windows;
		await fireEvent.click(await first.ui.findByTitle('Start'));
		const dialog = await first.ui.findByRole('dialog');
		await fireEvent.input(fieldInput(dialog, 'Password'), { target: { value: 'hackme' } });
		const before = places(dialog);

		saved[0] = savedEncoder({ host: 'other.example' });
		await state.reload();
		expect(await within(dialog).findByText('http://other.example:8000')).toBeInTheDocument();
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Start' }));

		expect(within(dialog).getByText('The server changed. Enter its password.')).toBeInTheDocument();
		expect(fieldInput(dialog, 'Password')).toHaveValue('');
		expect(fieldInput(dialog, 'Password')).toHaveFocus();
		expect(places(dialog)).toEqual(before);
		expect(host.start).toHaveBeenCalledOnce();

		await fireEvent.input(fieldInput(dialog, 'Password'), { target: { value: 'hackme-other' } });
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Start' }));

		await waitFor(() =>
			expect(host.start).toHaveBeenLastCalledWith('main', {
				password: 'hackme-other',
				server: { ...SERVER, host: 'other.example' },
				remember: false
			})
		);
	});

	it('stops asking for the password of an encoder that another window deleted, without a message', async () => {
		const { windows, host, saved, state } = await renderWindows(savedEncoder());
		withoutStoredPassword(host);
		const [first] = windows;
		await fireEvent.click(await first.ui.findByTitle('Start'));
		await first.ui.findByRole('dialog');

		saved.length = 0;
		await state.reload();

		await waitFor(() => expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument());
		expect(first.showToast).not.toHaveBeenCalled();
	});

	it('closes the question to delete an encoder that another window deleted, without a message', async () => {
		const { windows, saved, state } = await renderWindows(savedEncoder());
		const [first, second] = windows;
		await fireEvent.click(await first.ui.findByTitle('Delete'));
		expect(first.ui.getByText('Delete Main stream?')).toBeInTheDocument();

		saved.length = 0;
		await state.reload();

		await waitFor(() => expect(first.ui.queryByRole('dialog')).not.toBeInTheDocument());
		expect(first.showToast).not.toHaveBeenCalled();
		expect(second.showToast).not.toHaveBeenCalled();
	});
});
