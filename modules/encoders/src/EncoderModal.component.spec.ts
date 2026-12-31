import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

import EncoderModal from './EncoderModal.svelte';
import { fakeHost, places, savedEncoder } from './fake-host';
import { overwriteGetLocale } from './paraglide/runtime.js';

function input(container: HTMLElement, label: string): HTMLInputElement {
	const field = within(container).getByText(label).closest('label');
	const element = field?.querySelector('input');
	if (!element) throw new Error(`no input labelled ${label}`);
	return element;
}

/** The server of `savedEncoder`. */
const SERVER = { host: 'radio.example', port: 8000, tls: false };
const ASKED_AT_START = 'Empty: asked at the start';
const UNCHANGED = 'Leave empty to keep it';
const USE_STORED = 'Use the stored password for this server too';
const WILL_BE_USED = 'The stored password will be used for this server.';

/** Waits until the host has said which server the stored password is for. */
async function storedPasswordKnown(baseElement: HTMLElement) {
	await waitFor(() =>
		expect(input(baseElement, 'Password').getAttribute('placeholder')).not.toBe('')
	);
}

/** Waits for the line that says the stored password will be used. */
const findUsed = (baseElement: HTMLElement) => within(baseElement).findByText(WILL_BE_USED);

describe('EncoderModal', () => {
	afterEach(() => overwriteGetLocale(() => 'en'));

	it('saves a new encoder without a password, which the host then asks for at its start', async () => {
		const { host } = fakeHost();
		const onClose = vi.fn();
		const { getByText, baseElement } = render(EncoderModal, { host, onClose });

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		await fireEvent.input(input(baseElement, 'Name'), { target: { value: 'Main' } });
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'radio.example' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(host.save).toHaveBeenCalledOnce();
		expect(host.storePassword).not.toHaveBeenCalled();
		expect(host.keepPasswordInMemory).not.toHaveBeenCalled();
		expect(host.passwordServer).not.toHaveBeenCalled();
	});

	it('shows every error of the form at once, whatever is in the password field', async () => {
		for (const password of ['', 'hackme']) {
			const { host } = fakeHost();
			host.save.mockRejectedValueOnce({
				kind: 'invalid',
				fields: [
					{ field: 'name', error: { kind: 'missingName' } },
					{ field: 'port', error: { kind: 'invalidPort' } }
				]
			});
			const { getByText, findByText, baseElement, unmount } = render(EncoderModal, {
				host,
				onClose: vi.fn()
			});

			await fireEvent.input(input(baseElement, 'Port'), { target: { value: '99999' } });
			await fireEvent.input(input(baseElement, 'Password'), { target: { value: password } });
			await fireEvent.click(getByText('Save'));

			expect(await findByText('Give the encoder a name.')).toBeInTheDocument();
			expect(getByText('Enter a port from 1 to 65535.')).toBeInTheDocument();
			expect(host.save).toHaveBeenCalledOnce();
			unmount();
		}
	});

	it('saves a new encoder, sends the password to the host and forgets it', async () => {
		const { host } = fakeHost();
		const onClose = vi.fn();
		const { getByText, baseElement } = render(EncoderModal, { host, onClose });

		await fireEvent.input(input(baseElement, 'Name'), { target: { value: ' Main ' } });
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'radio.example' } });
		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.input(input(baseElement, 'Genre'), { target: { value: 'Jazz' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(onClose).toHaveBeenCalled());
		const saved = host.save.mock.calls[0][0];
		expect(saved).toEqual({
			name: 'Main',
			encoderId: expect.any(String),
			bitrateKbps: 128,
			sampleRate: 44100,
			channels: 2,
			host: 'radio.example',
			port: 8000,
			tls: false,
			mount: '/stream',
			username: 'source',
			publicListing: false,
			streamName: null,
			description: null,
			genre: 'Jazz',
			url: null
		});
		expect(JSON.stringify(saved)).not.toContain('hackme');
		expect(host.storePassword).toHaveBeenCalledWith(
			saved.encoderId,
			{ host: 'radio.example', port: 8000, tls: false },
			'hackme'
		);
		expect(input(baseElement, 'Password').value).toBe('');
	});

	it('hands the saved encoder to onSaved once its password is stored, before it closes', async () => {
		const { host } = fakeHost();
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const encoder = savedEncoder({ username: 'source' });
		const { getByText, baseElement } = render(EncoderModal, { host, encoder, onSaved, onClose });

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(onSaved).toHaveBeenCalledExactlyOnceWith(encoder);
		expect(host.storePassword.mock.invocationCallOrder[0]).toBeLessThan(
			onSaved.mock.invocationCallOrder[0]
		);
		expect(onSaved.mock.invocationCallOrder[0]).toBeLessThan(onClose.mock.invocationCallOrder[0]);
	});

	it('saves with TLS on once the checkbox is checked', async () => {
		const { host } = fakeHost();
		const { getByText, getByRole, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});
		expect(getByRole('checkbox', { name: 'Use TLS (https)' })).not.toBeChecked();

		await fireEvent.click(getByRole('checkbox', { name: 'Use TLS (https)' }));
		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.save).toHaveBeenCalled());
		expect(host.save.mock.calls[0][0]).toMatchObject({ tls: true });
	});

	it('shows the checkbox checked for an encoder that streams over TLS', () => {
		const { host } = fakeHost();
		const { getByRole } = render(EncoderModal, {
			host,
			encoder: savedEncoder({ tls: true }),
			onClose: vi.fn()
		});

		expect(getByRole('checkbox', { name: 'Use TLS (https)' })).toBeChecked();
	});

	it('shows each error the host found next to its field', async () => {
		const { host } = fakeHost();
		host.save.mockRejectedValueOnce({
			kind: 'invalid',
			fields: [
				{ field: 'name', error: { kind: 'missingName' } },
				{ field: 'bitrateKbps', error: { kind: 'unsupportedBitrate', value: 33 } },
				{ field: 'mount', error: { kind: 'invalidMount' } },
				{ field: 'streamName', error: { kind: 'controlCharacter', value: 'streamName' } }
			]
		});
		const onClose = vi.fn();
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose
		});

		await fireEvent.click(getByText('Save'));

		expect(await findByText('Give the encoder a name.')).toBeInTheDocument();
		expect(getByText("MP3 can't use 33 kbps at this sample rate.")).toBeInTheDocument();
		expect(getByText('A mount starts with / and has a name, like /live.')).toBeInTheDocument();
		expect(getByText('Remove control characters.')).toBeInTheDocument();
		expect(input(baseElement, 'Mount')).toHaveAttribute('aria-invalid', 'true');
		expect(input(baseElement, 'Host')).not.toHaveAttribute('aria-invalid');
		expect(host.storePassword).not.toHaveBeenCalled();
		expect(onClose).not.toHaveBeenCalled();
	});

	it('says the encoder was not saved when the error has no field in the form', async () => {
		const { host } = fakeHost();
		host.save.mockRejectedValueOnce({
			kind: 'invalid',
			fields: [{ field: 'encoderId', error: { kind: 'invalidEncoderId' } }]
		});
		const { getByText, findByRole } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await fireEvent.click(getByText('Save'));

		expect(await findByRole('alert')).toHaveTextContent("Streamline couldn't save the encoder.");
		expect(await findByRole('alert')).toHaveClass('select-text');
	});

	it.each(['65536', '99999', '-1', '0'])(
		'shows the error of port %s together with the other errors of the save',
		async (port) => {
			const { host } = fakeHost();
			host.save.mockRejectedValueOnce({
				kind: 'invalid',
				fields: [
					{ field: 'name', error: { kind: 'missingName' } },
					{ field: 'port', error: { kind: 'invalidPort' } }
				]
			});
			const { getByText, findByText, baseElement } = render(EncoderModal, {
				host,
				encoder: savedEncoder(),
				onClose: vi.fn()
			});

			await fireEvent.input(input(baseElement, 'Name'), { target: { value: '' } });
			await fireEvent.input(input(baseElement, 'Port'), { target: { value: port } });
			await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
			await fireEvent.click(getByText('Save'));

			expect(await findByText('Enter a port from 1 to 65535.')).toBeInTheDocument();
			expect(getByText('Give the encoder a name.')).toBeInTheDocument();
			expect(input(baseElement, 'Port')).toHaveAttribute('aria-invalid', 'true');
			expect(input(baseElement, 'Port').value).toBe(port);
			// The host reads no number past 16 bits, and refuses 0.
			expect(host.save.mock.calls[0][0].port).toBe(0);
			expect(host.storePassword).not.toHaveBeenCalled();
		}
	);

	it.each([1, 65535])('saves port %i', async (port) => {
		const { host } = fakeHost();
		const { getByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await fireEvent.input(input(baseElement, 'Port'), { target: { value: String(port) } });
		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.save).toHaveBeenCalled());
		expect(host.save.mock.calls[0][0].port).toBe(port);
	});

	it('keeps the stored password of an encoder when the field stays empty', async () => {
		const { host } = fakeHost();
		const onClose = vi.fn();
		const encoder = savedEncoder({ username: 'dj', streamName: 'Test FM' });
		host.passwordServer.mockResolvedValue(SERVER);
		const { getByText, baseElement } = render(EncoderModal, { host, encoder, onClose });

		await storedPasswordKnown(baseElement);
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', UNCHANGED);
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(host.passwordServer).toHaveBeenCalledExactlyOnceWith('main');
		expect(host.save).toHaveBeenCalledWith(encoder);
		expect(host.storePassword).not.toHaveBeenCalled();
	});

	it('says the password is asked at the start when the encoder has none stored', async () => {
		const { host } = fakeHost();
		host.passwordServer.mockResolvedValue(null);
		const { getByText, queryByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await storedPasswordKnown(baseElement);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
		await fireEvent.click(getByText('Save'));
		await waitFor(() => expect(host.save).toHaveBeenCalledOnce());
	});

	it('says nothing about the password until the host has answered, and saves meanwhile', async () => {
		const { host } = fakeHost();
		host.passwordServer.mockReturnValue(new Promise(() => {}));
		const { getByText, queryByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', '');
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
		await fireEvent.click(getByText('Save'));
		await waitFor(() => expect(host.save).toHaveBeenCalledOnce());
	});

	it('treats a host that can not say as an encoder without a stored password', async () => {
		const { host } = fakeHost();
		host.passwordServer.mockRejectedValue({ kind: 'failed', message: 'no' });
		const { queryByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await storedPasswordKnown(baseElement);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
	});

	it.each([
		['host', 'Host', 'other.example'],
		['port', 'Port', '8001']
	])(
		'saves without a password once the %s changes, and the host asks for it at the start',
		async (_what, label, value) => {
			const { host } = fakeHost();
			const onClose = vi.fn();
			const { getByText, baseElement } = render(EncoderModal, {
				host,
				encoder: savedEncoder(),
				onClose
			});
			await storedPasswordKnown(baseElement);

			await fireEvent.input(input(baseElement, label), { target: { value } });
			expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
			await fireEvent.click(getByText('Save'));

			await waitFor(() => expect(onClose).toHaveBeenCalled());
			expect(host.save).toHaveBeenCalledOnce();
			expect(host.storePassword).not.toHaveBeenCalled();
			expect(input(baseElement, 'Password')).not.toHaveAttribute('aria-invalid');
		}
	);

	it('has no error under the password once the server is put back', async () => {
		const { host } = fakeHost();
		const { getByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});
		await storedPasswordKnown(baseElement);

		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(getByText('Save'));
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'radio.example' } });

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', UNCHANGED);
		expect(input(baseElement, 'Password')).not.toHaveAttribute('aria-invalid');
		const errors = [...baseElement.querySelectorAll('[data-slot="error"]')];
		expect(errors.map((error) => error.textContent?.trim())).toEqual(errors.map(() => ''));
	});

	it('keeps the stored password once TLS goes on, without a question or a button', async () => {
		const { host } = fakeHost();
		const { getByText, getByRole, queryByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});
		await storedPasswordKnown(baseElement);

		await fireEvent.click(getByRole('checkbox', { name: 'Use TLS (https)' }));

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', UNCHANGED);
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
		await fireEvent.click(getByText('Save'));
		await waitFor(() => expect(host.save).toHaveBeenCalledOnce());
		expect(host.usePasswordForServer).not.toHaveBeenCalled();
		expect(host.storePassword).not.toHaveBeenCalled();
	});

	it('asks for the password at the start once TLS goes off, and offers the stored one', async () => {
		const { host } = fakeHost();
		host.passwordServer.mockResolvedValue({ ...SERVER, tls: true });
		const { getByRole, getByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder({ tls: true }),
			onClose: vi.fn()
		});
		await storedPasswordKnown(baseElement);
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', UNCHANGED);

		await fireEvent.click(getByRole('checkbox', { name: 'Use TLS (https)' }));

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		expect(getByText(USE_STORED)).toBeInTheDocument();
	});

	it('stores the password that is entered for the new server under that server', async () => {
		const { host } = fakeHost();
		const { getByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await fireEvent.input(input(baseElement, 'Host'), { target: { value: ' other.example ' } });
		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() =>
			expect(host.storePassword).toHaveBeenCalledExactlyOnceWith(
				'main',
				{ ...SERVER, host: 'other.example' },
				'hackme'
			)
		);
	});

	it('keeps the stored password when only the mount, the user or the case of the host changes', async () => {
		const { host } = fakeHost();
		const { getByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await storedPasswordKnown(baseElement);
		await fireEvent.input(input(baseElement, 'Mount'), { target: { value: '/other' } });
		await fireEvent.input(input(baseElement, 'User name'), { target: { value: 'dj' } });
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'Radio.Example' } });
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', UNCHANGED);
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.save).toHaveBeenCalledOnce());
		expect(host.storePassword).not.toHaveBeenCalled();
	});

	it('stores the password for the server it saved, whatever the form says by the time the keychain is answered', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await findByText('There is no keychain');
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(getByText("Don't save"));

		await waitFor(() => expect(host.storePassword).toHaveBeenCalledTimes(2));
		expect(host.storePassword).toHaveBeenLastCalledWith('main', SERVER, 'hackme');
	});

	it('asks where the password goes when there is no keychain, then stores it there', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		const onClose = vi.fn();
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await fireEvent.click(await findByText("Don't save"));

		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(host.chooseFallback).toHaveBeenCalledWith('askAtStart');
		expect(host.storePassword).toHaveBeenCalledTimes(2);
	});

	it.each([
		[
			'en',
			'Password',
			'Save',
			'Anyone with access to this account can read the file. Plugins can read the password too.'
		],
		[
			'nl',
			'Wachtwoord',
			'Opslaan',
			'Iedereen met toegang tot dit account kan het bestand lezen. Plugins kunnen het wachtwoord ook lezen.'
		]
	] as const)(
		'says who can read a password that goes to a local file, in %s',
		async (language, passwordLabel, saveLabel, hint) => {
			overwriteGetLocale(() => language);
			const { host } = fakeHost();
			host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
			const { getByText, findByText, baseElement } = render(EncoderModal, {
				host,
				encoder: savedEncoder(),
				onClose: vi.fn()
			});

			await fireEvent.input(input(baseElement, passwordLabel), { target: { value: 'hackme' } });
			await fireEvent.click(getByText(saveLabel));

			expect(await findByText(hint)).toBeInTheDocument();
		}
	);

	it('hands onSaved the encoder it saved, whatever the form says by the time the keychain is answered', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder({ username: 'source' }),
			onSaved,
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await findByText('There is no keychain');
		await fireEvent.input(input(baseElement, 'Mount'), { target: { value: '/changed' } });
		await fireEvent.click(getByText("Don't save"));

		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(host.save).toHaveBeenCalledOnce();
		expect(host.save.mock.calls[0][0].mount).toBe('/live');
		expect(onSaved).toHaveBeenCalledExactlyOnceWith(host.save.mock.calls[0][0]);
	});

	it('stays open until a save that is under way is done', async () => {
		const { host } = fakeHost();
		let finishSave: () => void = () => {};
		host.save.mockReturnValueOnce(new Promise((resolve) => (finishSave = () => resolve(null))));
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const { getByText, getByTitle } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onSaved,
			onClose
		});

		await fireEvent.click(getByText('Save'));
		expect(getByText('Cancel')).toBeDisabled();
		await fireEvent.click(getByText('Cancel'));
		await fireEvent.keyDown(window, { key: 'Escape' });
		await fireEvent.click(getByTitle('Close'));
		expect(onClose).not.toHaveBeenCalled();
		finishSave();

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		expect(onSaved).toHaveBeenCalledOnce();
	});

	it('keeps the password in memory, saves and closes when the keychain question is cancelled', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const encoder = savedEncoder({ username: 'source' });
		const { getByText, findByText, getAllByText, baseElement } = render(EncoderModal, {
			host,
			encoder,
			onSaved,
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await findByText('There is no keychain');
		await fireEvent.click(getAllByText('Cancel')[1]);

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		expect(host.chooseFallback).not.toHaveBeenCalled();
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('main', SERVER, 'hackme');
		expect(onSaved).toHaveBeenCalledExactlyOnceWith(encoder);
		expect(host.keepPasswordInMemory.mock.invocationCallOrder[0]).toBeLessThan(
			onSaved.mock.invocationCallOrder[0]
		);
		expect(input(baseElement, 'Password').value).toBe('');
	});

	it('keeps the password of a new encoder in memory when the keychain question is cancelled', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const { getByText, findByText, getAllByText, baseElement } = render(EncoderModal, {
			host,
			onSaved,
			onClose
		});

		await fireEvent.input(input(baseElement, 'Name'), { target: { value: 'Main' } });
		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await findByText('There is no keychain');
		await fireEvent.click(getAllByText('Cancel')[1]);

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		const saved = host.save.mock.calls[0][0];
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith(
			saved.encoderId,
			{ host: '', port: 8000, tls: false },
			'hackme'
		);
		expect(onSaved).toHaveBeenCalledExactlyOnceWith(saved);
	});

	it('keeps the password in memory when the keychain question is closed instead of answered', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		const onClose = vi.fn();
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await findByText('There is no keychain');
		await fireEvent.keyDown(window, { key: 'Escape' });

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('main', SERVER, 'hackme');
	});

	it('keeps the password in memory when the host could not store it', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'keychain', message: 'denied' });
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const encoder = savedEncoder({ username: 'source' });
		const { getByText, baseElement } = render(EncoderModal, {
			host,
			encoder,
			onSaved,
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		expect(host.storePassword).toHaveBeenCalledOnce();
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('main', SERVER, 'hackme');
		expect(onSaved).toHaveBeenCalledExactlyOnceWith(encoder);
	});

	it('closes without keeping the password again when a locked keychain made the host keep it in memory', async () => {
		const { host } = fakeHost();
		host.storePassword.mockResolvedValueOnce('keychainLocked');
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const encoder = savedEncoder({ username: 'source' });
		const { getByText, baseElement } = render(EncoderModal, {
			host,
			encoder,
			onSaved,
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		expect(host.keepPasswordInMemory).not.toHaveBeenCalled();
		expect(onSaved).toHaveBeenCalledExactlyOnceWith(encoder);
		expect(input(baseElement, 'Password').value).toBe('');
	});

	it('keeps the password in memory when it can not be stored after the keychain answer either', async () => {
		const { host } = fakeHost();
		host.storePassword
			.mockRejectedValueOnce({ kind: 'noKeychain' })
			.mockRejectedValueOnce({ kind: 'db', message: 'full' });
		const onClose = vi.fn();
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await fireEvent.click(await findByText("Don't save"));

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('main', SERVER, 'hackme');
	});

	it('keeps the password in memory when the keychain answer could not be saved', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		host.chooseFallback.mockRejectedValueOnce({ kind: 'db', message: 'full' });
		const onClose = vi.fn();
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		await fireEvent.click(await findByText("Don't save"));

		await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('main', SERVER, 'hackme');
	});

	it('says the password was not stored, and stays open, when it can not be kept in memory either', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'keychain', message: 'denied' });
		host.keepPasswordInMemory.mockRejectedValueOnce({ kind: 'invalid', message: 'too long' });
		const onSaved = vi.fn();
		const onClose = vi.fn();
		const { getByText, findByText, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onSaved,
			onClose
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));

		expect(await findByText("Streamline couldn't store the password.")).toBeInTheDocument();
		expect(input(baseElement, 'Password').value).toBe('');
		await waitFor(() => expect(input(baseElement, 'Password')).toHaveFocus());
		expect(onSaved).not.toHaveBeenCalled();
		expect(onClose).not.toHaveBeenCalled();
	});
});

describe('the focus of the encoder dialog', () => {
	it.each([
		['adding', undefined],
		['editing', savedEncoder()]
	])('starts in Name when %s an encoder', (_case, encoder) => {
		const { host } = fakeHost();
		const { baseElement } = render(EncoderModal, { host, encoder, onClose: vi.fn() });

		expect(input(baseElement, 'Name')).toHaveFocus();
	});

	it('starts on Cancel when it asks where the password goes', async () => {
		const { host } = fakeHost();
		host.storePassword.mockRejectedValueOnce({ kind: 'noKeychain' });
		const { getByText, findByRole, baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });
		await fireEvent.click(getByText('Save'));
		const question = await findByRole('dialog', { name: 'There is no keychain' });

		expect(within(question).getByRole('button', { name: 'Cancel' })).toHaveFocus();
	});
});

describe('the focus after a save the host refused', () => {
	/** Refuses the next save. Chromium takes the focus from Save once Save is disabled. */
	function refuse(host: ReturnType<typeof fakeHost>['host'], err: object, goTo?: HTMLElement) {
		host.save.mockImplementationOnce(() => {
			if (goTo) goTo.focus();
			else (document.activeElement as HTMLElement).blur();
			return Promise.reject(err);
		});
	}

	function renderDialog() {
		const { host } = fakeHost();
		const rendered = render(EncoderModal, { host, encoder: savedEncoder(), onClose: vi.fn() });
		const save = rendered.getByRole('button', { name: 'Save' });
		save.focus();
		return { ...rendered, host, save };
	}

	it('goes to the first field with an error', async () => {
		const { host, save, baseElement } = renderDialog();
		refuse(host, {
			kind: 'invalid',
			fields: [
				{ field: 'mount', error: { kind: 'invalidMount' } },
				{ field: 'host', error: { kind: 'invalidHost' } }
			]
		});

		await fireEvent.click(save);

		await waitFor(() => expect(input(baseElement, 'Host')).toHaveFocus());
	});

	it('goes back to Save when no field is named', async () => {
		const { host, save, findByRole } = renderDialog();
		refuse(host, { kind: 'failed', message: 'disk full' });

		await fireEvent.click(save);
		await findByRole('alert');

		await waitFor(() => expect(save).toHaveFocus());
	});

	it('stays where the user has gone meanwhile', async () => {
		const elsewhere = document.createElement('input');
		document.body.append(elsewhere);
		const { host, save, findByRole } = renderDialog();
		refuse(host, { kind: 'failed', message: 'disk full' }, elsewhere);

		await fireEvent.click(save);
		await findByRole('alert');
		await tick();

		expect(elsewhere).toHaveFocus();
		elsewhere.remove();
	});
});

describe('using the stored password for another server', () => {
	const OTHER = { ...SERVER, host: 'other.example' };

	async function editOther(host: ReturnType<typeof fakeHost>['host'], changes = {}) {
		const view = render(EncoderModal, {
			host,
			encoder: savedEncoder(changes),
			onClose: vi.fn()
		});
		await storedPasswordKnown(view.baseElement);
		return view;
	}

	it('offers the button once the host or the port changed, and not before', async () => {
		const { host } = fakeHost();
		const { baseElement, queryByText } = await editOther(host);
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();

		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		expect(queryByText(USE_STORED)).toBeInTheDocument();
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'Radio.Example ' } });
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
		await fireEvent.input(input(baseElement, 'Port'), { target: { value: '8001' } });
		expect(queryByText(USE_STORED)).toBeInTheDocument();
	});

	it('does not offer it without a stored password, for a new encoder, or for a server that is not whole', async () => {
		const { host } = fakeHost();
		const added = render(EncoderModal, { host, onClose: vi.fn() });
		await fireEvent.input(input(added.baseElement, 'Host'), { target: { value: 'other.example' } });
		expect(added.queryByText(USE_STORED)).not.toBeInTheDocument();
		added.unmount();
		host.passwordServer.mockResolvedValueOnce(null);
		const without = await editOther(host);
		await fireEvent.input(input(without.baseElement, 'Host'), {
			target: { value: 'other.example' }
		});
		expect(without.queryByText(USE_STORED)).not.toBeInTheDocument();
		without.unmount();

		const { baseElement, queryByText } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: '  ' } });
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.input(input(baseElement, 'Port'), { target: { value: '99999' } });
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
		await fireEvent.input(input(baseElement, 'Port'), { target: { value: '0' } });
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
	});

	it('asks the host for the server of the form, and after a yes saves without typing the password', async () => {
		const { host } = fakeHost();
		const onClose = vi.fn();
		const { baseElement, getByText, queryByText } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose
		});
		await storedPasswordKnown(baseElement);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: ' other.example ' } });

		await fireEvent.click(getByText(USE_STORED));

		await waitFor(() => expect(queryByText(USE_STORED)).not.toBeInTheDocument());
		expect(host.usePasswordForServer).toHaveBeenCalledExactlyOnceWith('main', OTHER);
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', UNCHANGED);
		expect(host.save).not.toHaveBeenCalled();
		await fireEvent.click(getByText('Save'));
		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(host.save.mock.calls[0][0]).toMatchObject({ host: 'other.example' });
		expect(host.storePassword).not.toHaveBeenCalled();
		expect(host.cancelPasswordForServer).not.toHaveBeenCalled();
	});

	it('says the stored password will be used after a yes, and nothing moves or is stored yet', async () => {
		const { host } = fakeHost();
		const { baseElement, getByText, queryByText } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		expect(queryByText(WILL_BE_USED)).not.toBeInTheDocument();
		const before = places(baseElement);

		await fireEvent.click(getByText(USE_STORED));

		expect(await findUsed(baseElement)).toBeInTheDocument();
		expect(queryByText(USE_STORED)).not.toBeInTheDocument();
		expect(places(baseElement)).toEqual(before);
		expect(host.save).not.toHaveBeenCalled();
		expect(host.storePassword).not.toHaveBeenCalled();
		expect(host.cancelPasswordForServer).not.toHaveBeenCalled();
	});

	it('lets the host drop the yes, and offers the button again, once the server changes', async () => {
		const { host } = fakeHost();
		const { baseElement, getByText, queryByText } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(getByText(USE_STORED));
		await findUsed(baseElement);

		await fireEvent.input(input(baseElement, 'Port'), { target: { value: '8001' } });

		await waitFor(() =>
			expect(host.cancelPasswordForServer).toHaveBeenCalledExactlyOnceWith('main')
		);
		expect(queryByText(WILL_BE_USED)).not.toBeInTheDocument();
		expect(getByText(USE_STORED)).toBeEnabled();
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		// Back at the server of the yes: the yes is gone, and the user is asked again.
		await fireEvent.input(input(baseElement, 'Port'), { target: { value: '8000' } });
		expect(queryByText(WILL_BE_USED)).not.toBeInTheDocument();
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		expect(getByText(USE_STORED)).toBeEnabled();
		expect(host.cancelPasswordForServer).toHaveBeenCalledOnce();
	});

	it('offers the button again 10 minutes after the yes, and a new yes gets its own 10 minutes', async () => {
		vi.useFakeTimers({ shouldAdvanceTime: true });
		try {
			const { host } = fakeHost();
			const { baseElement, getByText, queryByText } = await editOther(host);
			await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
			const before = places(baseElement);
			await fireEvent.click(getByText(USE_STORED));
			await findUsed(baseElement);

			await vi.advanceTimersByTimeAsync(9 * 60_000);
			expect(queryByText(WILL_BE_USED)).toBeInTheDocument();
			expect(host.cancelPasswordForServer).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(60_000);

			expect(queryByText(WILL_BE_USED)).not.toBeInTheDocument();
			expect(getByText(USE_STORED)).toBeEnabled();
			expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
			expect(places(baseElement)).toEqual(before);
			expect(host.cancelPasswordForServer).toHaveBeenCalledExactlyOnceWith('main');
			await fireEvent.click(getByText(USE_STORED));
			await findUsed(baseElement);
			await vi.advanceTimersByTimeAsync(9 * 60_000);
			expect(queryByText(WILL_BE_USED)).toBeInTheDocument();
		} finally {
			vi.useRealTimers();
		}
	});

	it('does not count on after the dialog has gone', async () => {
		vi.useFakeTimers({ shouldAdvanceTime: true });
		try {
			const { host } = fakeHost();
			const view = await editOther(host);
			await fireEvent.input(input(view.baseElement, 'Host'), {
				target: { value: 'other.example' }
			});
			await fireEvent.click(view.getByText(USE_STORED));
			await findUsed(view.baseElement);
			view.unmount();

			await vi.advanceTimersByTimeAsync(20 * 60_000);

			expect(host.cancelPasswordForServer).toHaveBeenCalledOnce();
		} finally {
			vi.useRealTimers();
		}
	});

	it('tells the host to drop the yes when the dialog is closed without a save, once', async () => {
		const { host } = fakeHost();
		const onClose = vi.fn();
		const view = render(EncoderModal, { host, encoder: savedEncoder(), onClose });
		await storedPasswordKnown(view.baseElement);
		await fireEvent.input(input(view.baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(view.getByText(USE_STORED));
		await findUsed(view.baseElement);

		await fireEvent.click(view.getByText('Cancel'));
		view.unmount();

		expect(onClose).toHaveBeenCalledOnce();
		expect(host.save).not.toHaveBeenCalled();
		expect(host.cancelPasswordForServer).toHaveBeenCalledExactlyOnceWith('main');
	});

	it('tells the host that the yes is dropped when the dialog goes away', async () => {
		const { host } = fakeHost();
		const onClose = vi.fn();
		const view = render(EncoderModal, { host, encoder: savedEncoder(), onClose });
		await storedPasswordKnown(view.baseElement);
		await fireEvent.input(input(view.baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(view.getByText(USE_STORED));
		await findUsed(view.baseElement);

		view.unmount();

		expect(host.cancelPasswordForServer).toHaveBeenCalledExactlyOnceWith('main');
		expect(host.save).not.toHaveBeenCalled();
	});

	it('does not tell the host anything when the dialog goes away without a yes', async () => {
		const { host } = fakeHost();
		const view = await editOther(host);
		await fireEvent.input(input(view.baseElement, 'Host'), { target: { value: 'other.example' } });

		view.unmount();

		expect(host.cancelPasswordForServer).not.toHaveBeenCalled();
	});

	it('does not mind that the host can not drop the yes', async () => {
		const { host } = fakeHost();
		host.cancelPasswordForServer.mockRejectedValue({ kind: 'invalid', message: 'gone' });
		const view = await editOther(host);
		await fireEvent.input(input(view.baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(view.getByText(USE_STORED));
		await findUsed(view.baseElement);

		await fireEvent.input(input(view.baseElement, 'Host'), { target: { value: 'third.example' } });
		view.unmount();

		expect(host.cancelPasswordForServer).toHaveBeenCalledTimes(1);
	});

	it('keeps the yes while a save is refused, and a save that is under way keeps it too', async () => {
		const { host } = fakeHost();
		host.save.mockRejectedValueOnce({
			kind: 'invalid',
			fields: [{ field: 'name', error: { kind: 'missingName' } }]
		});
		const onClose = vi.fn();
		const { baseElement, getByText } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose
		});
		await storedPasswordKnown(baseElement);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(getByText(USE_STORED));
		await findUsed(baseElement);

		await fireEvent.click(getByText('Save'));
		await waitFor(() => expect(host.save).toHaveBeenCalledOnce());

		expect(onClose).not.toHaveBeenCalled();
		expect(getByText(WILL_BE_USED)).toBeInTheDocument();
		expect(host.cancelPasswordForServer).not.toHaveBeenCalled();
		await fireEvent.click(getByText('Save'));
		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(host.cancelPasswordForServer).not.toHaveBeenCalled();
	});

	it('takes the earlier yes away while it asks again', async () => {
		const { host } = fakeHost();
		host.usePasswordForServer.mockResolvedValueOnce(true).mockResolvedValueOnce(false);
		const { baseElement, getByText, queryByText } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.click(getByText(USE_STORED));
		await findUsed(baseElement);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'third.example' } });

		await fireEvent.click(getByText(USE_STORED));

		await waitFor(() => expect(host.usePasswordForServer).toHaveBeenCalledTimes(2));
		expect(queryByText(WILL_BE_USED)).not.toBeInTheDocument();
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		expect(queryByText(WILL_BE_USED)).not.toBeInTheDocument();
		expect(getByText(USE_STORED)).toBeInTheDocument();
	});

	it('changes nothing after a no', async () => {
		const { host } = fakeHost();
		host.usePasswordForServer.mockResolvedValue(false);
		const { baseElement, getByText, findByText, queryByRole } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		const before = places(baseElement);

		await fireEvent.click(getByText(USE_STORED));

		await waitFor(() => expect(host.usePasswordForServer).toHaveBeenCalledOnce());
		expect(await findByText(USE_STORED)).toBeEnabled();
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		expect(queryByRole('alert')).not.toBeInTheDocument();
		expect(places(baseElement)).toEqual(before);
		expect(host.save).not.toHaveBeenCalled();
	});

	it('says it could not use the password when the host refuses, and offers it again', async () => {
		const { host } = fakeHost();
		host.usePasswordForServer.mockRejectedValueOnce({ kind: 'invalid', message: 'changed' });
		const { baseElement, getByText, findByRole } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });

		await fireEvent.click(getByText(USE_STORED));

		expect(await findByRole('alert')).toHaveTextContent(
			"Streamline couldn't use the stored password for this server."
		);
		expect(getByText(USE_STORED)).toBeEnabled();
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		await fireEvent.click(getByText(USE_STORED));
		await waitFor(() => expect(host.usePasswordForServer).toHaveBeenCalledTimes(2));
	});

	it('does not save while the question is open, and keeps the server that was asked about', async () => {
		const { host } = fakeHost();
		let answer: (yes: boolean) => void = () => {};
		host.usePasswordForServer.mockReturnValue(new Promise((resolve) => (answer = resolve)));
		const { baseElement, getByText } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });

		await fireEvent.click(getByText(USE_STORED));

		expect(getByText(USE_STORED)).toBeDisabled();
		expect(getByText('Save')).toBeDisabled();
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'third.example' } });
		answer(true);
		await waitFor(() => expect(getByText('Save')).toBeEnabled());
		// The yes was for the first server: the third one has no password.
		expect(host.usePasswordForServer).toHaveBeenCalledExactlyOnceWith('main', OTHER);
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		expect(getByText(USE_STORED)).toBeEnabled();
		// The host got the yes for the first server while the form was on the third: it drops it.
		await waitFor(() =>
			expect(host.cancelPasswordForServer).toHaveBeenCalledExactlyOnceWith('main')
		);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', ASKED_AT_START);
		expect(getByText(USE_STORED)).toBeEnabled();
	});

	it('never has the password in a call to the host', async () => {
		const { host } = fakeHost();
		const { baseElement, getByText } = await editOther(host);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		await fireEvent.input(input(baseElement, 'Password'), { target: { value: 'hackme' } });

		await fireEvent.click(getByText(USE_STORED));

		await waitFor(() => expect(host.usePasswordForServer).toHaveBeenCalledOnce());
		expect(JSON.stringify(host.usePasswordForServer.mock.calls)).not.toContain('hackme');
	});
});

describe('the layout of the encoder dialog', () => {
	const RUNNING_NOTE = 'This encoder is running. Saving restarts it with the changes.';

	function dialogOf(baseElement: HTMLElement): HTMLElement {
		const dialog = baseElement.querySelector<HTMLElement>('[role="dialog"]');
		if (!dialog) throw new Error('no dialog is open');
		return dialog;
	}

	it('has a slot for a message by the buttons and one for the error of every field', () => {
		const { host } = fakeHost();
		const { baseElement } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});

		const slots = places(dialogOf(baseElement)).filter((place) => place.startsWith('slot '));

		expect(slots.filter((place) => place.startsWith('slot message '))).toHaveLength(1);
		expect(slots.filter((place) => place.startsWith('slot error '))).toHaveLength(13);
	});

	it('moves nothing when the encoder starts or stops while the dialog is open', async () => {
		const { host } = fakeHost();
		const { baseElement, rerender, getByText, queryByText } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			running: false,
			onClose: vi.fn()
		});
		const stopped = places(dialogOf(baseElement));

		await rerender({ running: true });

		expect(getByText(RUNNING_NOTE)).toBeInTheDocument();
		expect(places(dialogOf(baseElement))).toEqual(stopped);
		await rerender({ running: false });
		expect(queryByText(RUNNING_NOTE)).not.toBeInTheDocument();
		expect(places(dialogOf(baseElement))).toEqual(stopped);
	});

	it('moves nothing when the server changes, and the stored password is offered or not', async () => {
		const { host } = fakeHost();
		const { baseElement, getByText, getByRole, queryByText } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});
		await storedPasswordKnown(baseElement);
		const before = places(dialogOf(baseElement));

		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'other.example' } });
		expect(getByText(USE_STORED)).toBeInTheDocument();
		expect(places(dialogOf(baseElement))).toEqual(before);
		await fireEvent.input(input(baseElement, 'Port'), { target: { value: '8001' } });
		await fireEvent.click(getByRole('checkbox', { name: 'Use TLS (https)' }));
		expect(places(dialogOf(baseElement))).toEqual(before);
		await fireEvent.click(getByText(USE_STORED));
		await waitFor(() => expect(queryByText(USE_STORED)).not.toBeInTheDocument());
		expect(places(dialogOf(baseElement))).toEqual(before);
		await fireEvent.input(input(baseElement, 'Host'), { target: { value: 'radio.example' } });
		expect(places(dialogOf(baseElement))).toEqual(before);
		await fireEvent.click(getByText('Save'));
		expect(places(dialogOf(baseElement))).toEqual(before);
	});

	it('has the room for the button of the stored password from the start, for an edit only', async () => {
		const { host } = fakeHost();
		const slotOf = (baseElement: HTMLElement) =>
			baseElement.querySelectorAll('[data-slot="stored-password"]');

		const added = render(EncoderModal, { host, onClose: vi.fn() });
		expect(slotOf(added.baseElement)).toHaveLength(0);
		added.unmount();
		const edited = render(EncoderModal, { host, encoder: savedEncoder(), onClose: vi.fn() });
		expect(slotOf(edited.baseElement)).toHaveLength(1);
		await storedPasswordKnown(edited.baseElement);

		expect(slotOf(edited.baseElement)).toHaveLength(1);
	});

	it('moves nothing when a save is refused, for a field or for the form', async () => {
		const { host } = fakeHost();
		const { baseElement, getByText, findByText, findByRole } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			running: true,
			onClose: vi.fn()
		});
		const before = places(dialogOf(baseElement));
		host.save.mockRejectedValueOnce({
			kind: 'invalid',
			fields: [
				{ field: 'host', error: { kind: 'invalidHost' } },
				{ field: 'port', error: { kind: 'invalidPort' } },
				{ field: 'mount', error: { kind: 'invalidMount' } }
			]
		});

		await fireEvent.click(getByText('Save'));
		await findByText('A mount starts with / and has a name, like /live.');
		expect(places(dialogOf(baseElement))).toEqual(before);

		host.save.mockRejectedValueOnce({ kind: 'failed', message: 'disk full' });
		await fireEvent.click(getByText('Save'));
		expect(await findByRole('alert')).toHaveTextContent("Streamline couldn't save the encoder.");
		expect(places(dialogOf(baseElement))).toEqual(before);
	});

	it('keeps the full text of a message readable when it does not fit', async () => {
		const { host } = fakeHost();
		const { baseElement, getByText, findByRole } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			running: true,
			onClose: vi.fn()
		});
		const message = baseElement.querySelector('[data-slot="message"]');

		expect(getByText(RUNNING_NOTE)).toHaveAttribute('title', RUNNING_NOTE);
		host.save.mockRejectedValueOnce({
			kind: 'invalid',
			fields: [{ field: 'host', error: { kind: 'invalidHost' } }]
		});
		await fireEvent.click(getByText('Save'));
		const error = getByText('Enter a host name or address, without a port or a slash.');

		expect(error).toHaveAttribute(
			'title',
			'Enter a host name or address, without a port or a slash.'
		);
		host.save.mockRejectedValueOnce({ kind: 'failed', message: 'disk full' });
		await fireEvent.click(getByText('Save'));
		expect(await findByRole('alert')).toHaveAttribute(
			'title',
			"Streamline couldn't save the encoder."
		);
		expect(message).toContainElement(await findByRole('alert'));
	});
});
