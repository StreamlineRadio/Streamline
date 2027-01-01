import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import LocalOutput from './LocalOutput.svelte';
import type { LocalOutputState, OutputDevice } from './local-output-state';

const devices: OutputDevice[] = [
	{ id: 'pipewire:speakers', name: 'Speakers', isDefault: true },
	{ id: 'pipewire:headphones', name: 'Headphones', isDefault: false }
];

const open: LocalOutputState = {
	deviceId: 'pipewire:headphones',
	deviceName: 'Headphones',
	status: 'open',
	volume: 1,
	delayMs: 0
};

function renderOutput(output: LocalOutputState | undefined, extra: Record<string, unknown> = {}) {
	const actions = {
		onpick: vi.fn(() => Promise.resolve()),
		onvolume: vi.fn()
	};
	const rendered = render(LocalOutput, { output, devices, ...actions, ...extra });
	return { ...rendered, ...actions };
}

const select = () => screen.getByRole('combobox', { name: 'Output device' }) as HTMLSelectElement;
const optionLabels = () => Array.from(select().options).map((option) => option.textContent?.trim());
const status = () => screen.getByTestId('local-output-status');

describe('LocalOutput', () => {
	it('lists the devices, marks the default and shows the one that plays', () => {
		renderOutput(open);

		expect(optionLabels()).toEqual(['Speakers (default)', 'Headphones']);
		expect(select().value).toBe('pipewire:headphones');
		expect(status()).toHaveTextContent('');
	});

	it('picks another device', async () => {
		const { onpick } = renderOutput(open);

		await fireEvent.change(select(), { target: { value: 'pipewire:speakers' } });

		expect(onpick).toHaveBeenCalledWith('pipewire:speakers');
	});

	it('goes back to the device that plays when a pick fails', async () => {
		const onpick = vi.fn(() => Promise.reject(new Error('did not open')));
		renderOutput(open, { onpick });

		await fireEvent.change(select(), { target: { value: 'pipewire:speakers' } });
		await tick();
		await Promise.resolve();

		expect(select().value).toBe('pipewire:headphones');
	});

	it('shows why the last pick failed', () => {
		renderOutput(open, { pickFailure: 'unsupported' });

		expect(status()).toHaveTextContent("That device can't play 48 kHz stereo.");
	});

	it('shows a missing device as missing, so picking it again once it is back is a change', async () => {
		const { onpick } = renderOutput({ ...open, status: 'missing' });

		expect(status()).toHaveTextContent('Device missing. The stream keeps going.');
		expect(optionLabels()).toEqual(['Headphones (missing)', 'Speakers (default)', 'Headphones']);
		expect(select().value).toBe('');

		await fireEvent.change(select(), { target: { value: 'pipewire:headphones' } });

		expect(onpick).toHaveBeenCalledWith('pipewire:headphones');
	});

	it('names a missing device by its id when the host never knew its name', () => {
		renderOutput({ ...open, deviceName: null, status: 'missing' }, { devices: [] });

		expect(optionLabels()).toEqual(['pipewire:headphones (missing)']);
	});

	it('shows a device that plays but left the list under its own name', () => {
		renderOutput({ ...open, deviceId: 'pipewire:usb', deviceName: 'USB' });

		expect(optionLabels()).toEqual(['USB', 'Speakers (default)', 'Headphones']);
		expect(select().value).toBe('pipewire:usb');
	});

	it('says there is no device, and has nothing to pick without devices', () => {
		renderOutput(
			{ deviceId: null, deviceName: null, status: 'none', volume: 1, delayMs: 0 },
			{ devices: [] }
		);

		expect(optionLabels()).toEqual(['No output device']);
		expect(select()).toBeDisabled();
		expect(status()).toHaveTextContent('No output device. The stream keeps going.');
	});

	it('asks for a device while the window has none', () => {
		renderOutput({ deviceId: null, deviceName: null, status: 'none', volume: 1, delayMs: 0 });

		expect(optionLabels()).toEqual(['No output device', 'Speakers (default)', 'Headphones']);
		expect(select()).toBeEnabled();
		expect(status()).toHaveTextContent('Pick a device to play on. The stream keeps going.');
	});

	it('says that the device of a new window opens, and another one can be picked meanwhile', async () => {
		const { onpick } = renderOutput({ ...open, deviceName: null, status: 'opening' });

		expect(status()).toHaveTextContent('Opening the device. The stream keeps going.');

		await fireEvent.change(select(), { target: { value: 'pipewire:speakers' } });

		expect(onpick).toHaveBeenCalledWith('pipewire:speakers');
	});

	it('says nothing until its state is known, and keeps everything in its place then', async () => {
		const { container, rerender } = renderOutput(undefined);
		const elements = () => Array.from(container.querySelectorAll('*:not(option)'));
		const elementsBefore = elements();
		expect(status().textContent!.trim()).toBe('');
		expect(optionLabels()).toEqual(['', 'Speakers (default)', 'Headphones']);
		expect(select()).toBeDisabled();

		await rerender({ output: open });

		expect(elements()).toEqual(elementsBefore);
		expect(select().value).toBe('pipewire:headphones');
	});

	it('has nothing to pick or turn without an audio engine', () => {
		renderOutput(undefined, { devices: [], hasEngine: false });

		expect(select()).toBeDisabled();
		expect(screen.getByRole('slider', { name: 'Volume' })).toBeDisabled();
		expect(status()).toHaveTextContent('No audio engine, so nothing plays here.');
	});

	it('keeps showing the device that plays while others come and go', async () => {
		const { rerender } = renderOutput(open);
		const usb: OutputDevice = { id: 'pipewire:usb', name: 'USB', isDefault: false };

		await rerender({ devices: [usb, ...devices] });
		expect(optionLabels()).toEqual(['USB', 'Speakers (default)', 'Headphones']);
		expect(select().value).toBe('pipewire:headphones');

		await rerender({ devices: devices.slice(0, 1) });
		expect(optionLabels()).toEqual(['Headphones', 'Speakers (default)']);
		expect(select().value).toBe('pipewire:headphones');

		await rerender({ devices });
		expect(optionLabels()).toEqual(['Speakers (default)', 'Headphones']);
		expect(select().value).toBe('pipewire:headphones');
	});

	describe('while its list is open', () => {
		const [speakers, headphones] = devices;
		const monitor = { id: 'pipewire:monitor', name: 'Monitor', isDefault: false };
		const shownAtFirst = ['Speakers (default)', 'Headphones', 'Monitor'];

		afterEach(() => vi.unstubAllGlobals());

		/** WebKit gives the focus of the window to the popup. */
		const popupOpens = async () => {
			await fireEvent.mouseDown(select());
			await fireEvent.blur(window);
		};
		const popupCloses = () => fireEvent.focus(window);

		it('stays as it was when a device goes and another comes, and then shows the new ones', async () => {
			const { rerender } = renderOutput(open, { devices: [speakers, headphones, monitor] });
			await popupOpens();

			await rerender({ devices: [{ ...speakers, isDefault: false }, monitor] });
			expect(optionLabels()).toEqual(shownAtFirst);

			await popupCloses();
			expect(optionLabels()).toEqual(['Headphones', 'Speakers', 'Monitor']);
		});

		it('gets no entry for a device that goes missing', async () => {
			const { rerender } = renderOutput(open, { devices: [speakers, headphones, monitor] });
			await popupOpens();

			await rerender({ output: { ...open, status: 'missing' }, devices: [speakers, monitor] });

			expect(optionLabels()).toEqual(shownAtFirst);
			expect(select().value).toBe('pipewire:headphones');
			expect(status()).toHaveTextContent('Device missing. The stream keeps going.');
		});

		it('picks the device that was clicked, and shows the new ones after that', async () => {
			const { onpick, rerender } = renderOutput(open, {
				devices: [speakers, headphones, monitor]
			});
			await popupOpens();
			await rerender({ devices: [monitor] });

			await fireEvent.change(select(), { target: { value: 'pipewire:speakers' } });

			expect(onpick).toHaveBeenCalledWith('pipewire:speakers');
			expect(optionLabels()).toEqual(['Headphones', 'Monitor']);
		});

		it('is held from the keyboard too, until the focus goes to something else', async () => {
			const { rerender } = renderOutput(open);
			select().focus();
			await fireEvent.keyDown(select(), { key: ' ' });

			await rerender({ devices: [speakers, headphones, monitor] });
			expect(optionLabels()).toEqual(['Speakers (default)', 'Headphones']);

			screen.getByRole('slider').focus();
			await tick();
			expect(optionLabels()).toEqual(shownAtFirst);
		});

		it('is let go when a click closes its popup, which Chromium tells nothing of', async () => {
			vi.stubGlobal('CSS', { supports: () => true });
			const { rerender } = renderOutput(open);
			await fireEvent.mouseDown(select());
			await rerender({ devices: [speakers] });
			let isOpen = true;
			const list = select();
			const matches = list.matches.bind(list);
			vi.spyOn(list, 'matches').mockImplementation((selector: string) =>
				selector === ':open' ? isOpen : matches(selector)
			);

			await fireEvent.pointerMove(window);
			expect(optionLabels()).toEqual(['Speakers (default)', 'Headphones']);

			isOpen = false;
			await fireEvent.pointerMove(window);
			expect(optionLabels()).toEqual(['Headphones', 'Speakers (default)']);
		});

		it('stays held when the mouse moves in an engine that does not know :open', async () => {
			vi.stubGlobal('CSS', { supports: () => false });
			const { rerender } = renderOutput(open);
			await fireEvent.mouseDown(select());
			await rerender({ devices: [speakers] });

			await fireEvent.pointerMove(window);

			expect(optionLabels()).toEqual(['Speakers (default)', 'Headphones']);
		});

		it('is not held by a right click, which opens no popup', async () => {
			const { rerender } = renderOutput(open);
			await fireEvent.mouseDown(select(), { button: 2 });

			await rerender({ devices: [speakers] });

			expect(optionLabels()).toEqual(['Headphones', 'Speakers (default)']);
		});

		it('is held when the click also gave the window its focus', async () => {
			const { rerender } = renderOutput(open);
			await fireEvent.mouseDown(select());
			await fireEvent.focus(window);
			await fireEvent.blur(window);

			await rerender({ devices: [speakers] });

			expect(optionLabels()).toEqual(['Speakers (default)', 'Headphones']);
		});
	});

	it('sets the volume and shows it in dB', async () => {
		const { onvolume, rerender } = renderOutput(open);
		const slider = screen.getByRole('slider', { name: 'Volume' });

		await fireEvent.input(slider, { target: { value: '0.5' } });
		await rerender({ output: { ...open, volume: 0.5 } });

		expect(onvolume).toHaveBeenCalledWith(0.5);
		expect(screen.getByTestId('local-output-volume')).toHaveTextContent('-6.0 dB');
	});

	it('shows full volume as 0 dB and silence as -inf', async () => {
		const { rerender } = renderOutput(open);
		expect(screen.getByTestId('local-output-volume')).toHaveTextContent('0.0 dB');

		await rerender({ output: { ...open, volume: 0 } });

		expect(screen.getByTestId('local-output-volume')).toHaveTextContent('-inf');
	});

	it('keeps every control in its place when the status line changes', async () => {
		const { rerender } = renderOutput(open);
		const statusLine = status();
		const classes = statusLine.className;

		await rerender({ output: { ...open, status: 'missing' } });

		expect(status()).toBe(statusLine);
		expect(status().className.split(' ')).toEqual(expect.arrayContaining(['h-4', 'truncate']));
		expect(classes.split(' ')).toEqual(expect.arrayContaining(['h-4', 'truncate']));
	});
});
