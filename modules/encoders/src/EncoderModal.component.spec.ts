import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, waitFor, within } from '@testing-library/svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

import EncoderModal from './EncoderModal.svelte';
import { fakeHost, savedEncoder } from './fake-host';

function input(container: HTMLElement, label: string): HTMLInputElement {
	const field = within(container).getByText(label).closest('label');
	const element = field?.querySelector('input');
	if (!element) throw new Error(`no input labelled ${label}`);
	return element;
}

describe('EncoderModal', () => {
	it('asks for the password of a new encoder before saving it', async () => {
		const { host } = fakeHost();
		const { getByText, baseElement } = render(EncoderModal, { host, onClose: vi.fn() });

		await fireEvent.input(input(baseElement, 'Name'), { target: { value: 'Main' } });
		await fireEvent.click(getByText('Save'));

		expect(getByText('Enter the source password.')).toBeInTheDocument();
		expect(input(baseElement, 'Password')).toHaveAttribute('aria-invalid', 'true');
		expect(host.save).not.toHaveBeenCalled();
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
			passwordRef: `encoder:${saved.encoderId}`,
			publicListing: false,
			streamName: null,
			description: null,
			genre: 'Jazz',
			url: null
		});
		expect(JSON.stringify(saved)).not.toContain('hackme');
		expect(host.storePassword).toHaveBeenCalledWith(saved.passwordRef, 'hackme');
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
		const { getByText, getByRole } = render(EncoderModal, {
			host,
			encoder: savedEncoder(),
			onClose: vi.fn()
		});
		expect(getByRole('checkbox', { name: 'Use TLS (https)' })).not.toBeChecked();

		await fireEvent.click(getByRole('checkbox', { name: 'Use TLS (https)' }));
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
		expect(getByText('Remove the line break or other control character.')).toBeInTheDocument();
		expect(input(baseElement, 'Mount')).toHaveAttribute('aria-invalid', 'true');
		expect(input(baseElement, 'Host')).not.toHaveAttribute('aria-invalid');
		expect(host.storePassword).not.toHaveBeenCalled();
		expect(onClose).not.toHaveBeenCalled();
	});

	it('says the encoder was not saved when the error has no field in the form', async () => {
		const { host } = fakeHost();
		host.save.mockRejectedValueOnce({
			kind: 'invalid',
			fields: [{ field: 'passwordRef', error: { kind: 'invalidPasswordRef' } }]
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

	it('keeps the stored password of an encoder when the field stays empty', async () => {
		const { host } = fakeHost();
		const onClose = vi.fn();
		const encoder = savedEncoder({ username: 'dj', streamName: 'Test FM' });
		const { getByText, baseElement } = render(EncoderModal, { host, encoder, onClose });

		expect(input(baseElement, 'Password')).toHaveAttribute('placeholder', 'Leave empty to keep it');
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(onClose).toHaveBeenCalled());
		expect(host.save).toHaveBeenCalledWith(encoder);
		expect(host.storePassword).not.toHaveBeenCalled();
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
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('encoder:main', 'hackme');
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
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith(saved.passwordRef, 'hackme');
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
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('encoder:main', 'hackme');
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
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('encoder:main', 'hackme');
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
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('encoder:main', 'hackme');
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
		expect(host.keepPasswordInMemory).toHaveBeenCalledExactlyOnceWith('encoder:main', 'hackme');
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
		expect(onSaved).not.toHaveBeenCalled();
		expect(onClose).not.toHaveBeenCalled();
	});
});
