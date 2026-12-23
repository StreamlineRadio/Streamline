import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';

vi.mock('@fortawesome/svelte-fontawesome', () => ({ FontAwesomeIcon: vi.fn() }));

import EncoderModal from './EncoderModal.svelte';
import { fakeHost, places, savedEncoder } from './fake-host';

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
		await fireEvent.click(getByText('Save'));

		await waitFor(() => expect(host.save).toHaveBeenCalled());
		expect(host.save.mock.calls[0][0].port).toBe(port);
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
