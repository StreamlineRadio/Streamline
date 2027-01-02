import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import Microphone from './Microphone.svelte';
import { readMicrophoneChoices, type MicrophoneChoices } from './microphone-choices';
import type { MicrophoneState } from './microphone-state';

const open: MicrophoneState = {
	isLive: false,
	isLocked: false,
	status: 'open',
	deviceId: 'pipewire:desk',
	deviceName: 'Desk microphone',
	channelCount: 2,
	level: { peak: [0, 0], rms: [0, 0] }
};
const held = { ...open, isLive: true };
const locked = { ...held, isLocked: true };
const missing = { ...open, status: 'missing' as const, channelCount: null };
/** Its device stands still, and is still open. */
const stalled = { ...open, status: 'missing' as const };

const devices = [
	{ id: 'pipewire:desk', name: 'Desk microphone', isDefault: true },
	{ id: 'pipewire:headset', name: 'Headset', isDefault: false }
];

const onchoose = vi.fn<(changes: Partial<MicrophoneChoices>) => void>();
const ontalk = vi.fn<(isDown: boolean) => void>();
const onlock = vi.fn<(locked: boolean) => void>();

const choices = (settings: Record<string, unknown> = {}) => readMicrophoneChoices(settings);

const renderWindow = (props: Partial<Parameters<typeof Microphone>[1]> = {}) =>
	render(Microphone, {
		microphone: open,
		choices: choices(),
		devices,
		onchoose,
		ontalk,
		onlock,
		...props
	});

const talkButton = () => screen.getByRole('button', { name: 'Hold to talk' });
const select = () => screen.getByRole('combobox', { name: 'Microphone' }) as HTMLSelectElement;
const status = () => screen.getByRole('status');
const gain = () => screen.getByRole('slider', { name: 'Gain' }) as HTMLInputElement;
const entries = () => [...select().options].map((option) => option.textContent?.trim());

beforeEach(() => {
	onchoose.mockReset();
	ontalk.mockReset();
	onlock.mockReset();
});

describe('The talk button', () => {
	const mouse = { pointerId: 1, button: 0, buttons: 1 };
	const press = () => fireEvent.pointerDown(talkButton(), mouse);

	it('talks for as long as it is held', async () => {
		renderWindow();

		await press();
		expect(ontalk.mock.calls).toEqual([[true]]);

		await fireEvent.pointerUp(talkButton(), { ...mouse, buttons: 0 });
		expect(ontalk.mock.calls).toEqual([[true], [false]]);
	});

	it('hears of a release outside the window, since it captures the pointer', async () => {
		const capture = vi.spyOn(Element.prototype, 'setPointerCapture');
		renderWindow();

		await press();

		expect(capture).toHaveBeenCalledExactlyOnceWith(1);
		expect(capture.mock.contexts).toEqual([talkButton()]);
	});

	it.each<[string, () => unknown]>([
		['is let go elsewhere on the page', () => fireEvent.pointerUp(document.body, mouse)],
		['is taken away by the system', () => fireEvent.pointerCancel(document.body, mouse)],
		['is captured by something else', () => fireEvent.lostPointerCapture(talkButton(), mouse)],
		[
			'comes back without its button, after a release that the page never heard of',
			() => fireEvent.pointerMove(document.body, { ...mouse, buttons: 0 })
		]
	])('stops when the pointer %s', async (_what, loseIt) => {
		renderWindow();
		await press();

		await loseIt();

		expect(ontalk).toHaveBeenLastCalledWith(false);
	});

	it('stops when the app loses the focus', async () => {
		renderWindow();
		await press();

		await fireEvent.blur(window);

		expect(ontalk).toHaveBeenLastCalledWith(false);
	});

	it('stops when the page goes out of view', async () => {
		renderWindow();
		await press();
		const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);

		await fireEvent(document, new Event('visibilitychange'));

		expect(ontalk).toHaveBeenLastCalledWith(false);
		hidden.mockRestore();
	});

	it('stops when its window goes', async () => {
		const { unmount } = renderWindow();
		await press();

		unmount();

		expect(ontalk).toHaveBeenLastCalledWith(false);
	});

	it.each([
		['goes', missing],
		['is taken away by the system', { ...open, status: 'denied' as const }]
	])('can still be let go after its microphone %s', async (_what, microphone) => {
		const { rerender } = renderWindow();
		await press();

		await rerender({ microphone });
		await fireEvent.pointerUp(document.body, mouse);

		expect(ontalk.mock.calls).toEqual([[true], [false]]);
	});

	it('is let go once', async () => {
		renderWindow();
		await press();

		await fireEvent.blur(window);
		await fireEvent.pointerUp(talkButton(), mouse);
		await fireEvent.lostPointerCapture(talkButton(), mouse);

		expect(ontalk.mock.calls).toEqual([[true], [false]]);
	});

	it('goes on when another finger leaves or moves', async () => {
		renderWindow();
		await press();

		await fireEvent.pointerUp(document.body, { ...mouse, pointerId: 2 });
		await fireEvent.pointerMove(document.body, { ...mouse, pointerId: 2, buttons: 0 });

		expect(ontalk.mock.calls).toEqual([[true]]);
	});

	it('goes on while the pointer moves with its button down', async () => {
		renderWindow();
		await press();

		await fireEvent.pointerMove(document.body, mouse);

		expect(ontalk.mock.calls).toEqual([[true]]);
	});

	it('leaves the right button alone', async () => {
		renderWindow();

		await fireEvent.pointerDown(talkButton(), { pointerId: 1, button: 2, buttons: 2 });

		expect(ontalk).not.toHaveBeenCalled();
	});

	it.each([
		[' ', 'Space'],
		['Enter', 'Enter']
	])('is held by the key "%s", also while that repeats', async (key, code) => {
		renderWindow();

		const first = await fireEvent.keyDown(talkButton(), { key, code });
		await fireEvent.keyDown(talkButton(), { key, code, repeat: true });
		expect(first).toBe(false);
		expect(ontalk.mock.calls).toEqual([[true]]);

		await fireEvent.keyUp(talkButton(), { key, code });
		expect(ontalk.mock.calls).toEqual([[true], [false]]);
	});

	it('stops when the focus goes while a key holds it', async () => {
		renderWindow();
		await fireEvent.keyDown(talkButton(), { key: ' ', code: 'Space' });

		await fireEvent.blur(talkButton());

		expect(ontalk).toHaveBeenLastCalledWith(false);
	});

	it.each([
		['is missing', missing],
		['is not there yet', undefined]
	])('does nothing while the microphone %s', async (_what, microphone) => {
		renderWindow({ microphone });

		expect(talkButton()).toHaveAttribute('aria-disabled', 'true');
		await press();

		expect(ontalk).not.toHaveBeenCalled();
	});

	it('talks in the moment that the microphone stands still too', async () => {
		renderWindow({ microphone: stalled });

		expect(talkButton()).toHaveAttribute('aria-disabled', 'false');
		await press();

		expect(ontalk.mock.calls).toEqual([[true]]);
	});

	it('has a ring around it while live that takes no clicks', async () => {
		const { rerender } = renderWindow();
		expect(screen.queryByTestId('microphone-ping')).toBeNull();

		await rerender({ microphone: held });

		expect(screen.getByTestId('microphone-ping')).toHaveClass('pointer-events-none');
		expect(talkButton()).toHaveAttribute('aria-pressed', 'true');
	});
});

describe('The lock', () => {
	it('keeps the microphone on air without a hand on the button', async () => {
		renderWindow();

		await fireEvent.click(screen.getByRole('button', { name: /^Stay live/ }));

		expect(onlock).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('is turned off with the same button', async () => {
		renderWindow({ microphone: locked });

		await fireEvent.click(screen.getByRole('button', { name: 'Go off air' }));

		expect(onlock).toHaveBeenCalledExactlyOnceWith(false);
	});

	it('cannot be turned on without a microphone', () => {
		renderWindow({ microphone: missing });

		expect(screen.getByRole('button', { name: /^Stay live/ })).toBeDisabled();
	});

	it('can be turned on in the moment that the microphone stands still', async () => {
		renderWindow({ microphone: stalled });
		const lock = screen.getByRole('button', { name: /^Stay live/ });
		expect(lock).toBeEnabled();

		await fireEvent.click(lock);

		expect(onlock).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('can be turned off in the moment that the microphone goes', () => {
		renderWindow({ microphone: { ...locked, status: 'missing' } });

		expect(screen.getByRole('button', { name: 'Go off air' })).toBeEnabled();
	});
});

describe('The status', () => {
	const noDevice = { ...missing, deviceId: null, deviceName: null };

	it.each<[string, Partial<Parameters<typeof Microphone>[1]>]>([
		['Off air.', {}],
		['Live while you hold the button.', { microphone: held }],
		['Live until you click "Locked".', { microphone: locked }],
		['Opening the microphone.', { microphone: { ...open, status: 'opening' } }],
		['Microphone missing.', { microphone: missing, devices: [] }],
		["Doesn't open. Another window may use it.", { microphone: missing }],
		['Microphone missing.', { microphone: stalled }],
		['Live, but the microphone is missing.', { microphone: { ...missing, isLive: true } }],
		['No microphone.', { microphone: noDevice, devices: [] }],
		['No access to the microphone.', { microphone: { ...open, status: 'denied' } }],
		["No audio engine, so you can't talk here.", { microphone: undefined, hasEngine: false }],
		['', { microphone: undefined }]
	])('says "%s"', (text, props) => {
		renderWindow(props);

		expect(status().textContent?.trim()).toBe(text);
	});

	it.each([
		['closed', "Local Output closed, so you don't hear yourself."],
		['missing', "Local Output has no device, so you don't hear yourself."],
		['none', "No Local Output, so you don't hear yourself."]
	] as const)('says why the user hears nothing of himself: %s', async (unheard, text) => {
		const { rerender } = renderWindow({ unheard, choices: choices({ selfMonitor: true }) });
		expect(status()).toHaveTextContent(text);

		await rerender({ choices: choices({ selfMonitor: false }) });
		expect(status()).toHaveTextContent('Off air.');
	});
});

it('says in the place of the buttons how to get the access that the system refuses', () => {
	renderWindow({ microphone: { ...open, status: 'denied' } });

	expect(screen.getByRole('alert')).toHaveTextContent('"Privacy & Security" and then "Microphone"');
	expect(screen.queryByRole('button', { name: 'Hold to talk' })).toBeNull();
	expect(screen.queryByRole('button', { name: /^Stay live/ })).toBeNull();
});

describe('The list of microphones', () => {
	it('has the default one on top, and is on it until another is picked', () => {
		renderWindow();

		expect(entries()).toEqual(['Default (Desk microphone)', 'Desk microphone', 'Headset']);
		expect(select().value).toBe('');
	});

	it('picks a microphone, and goes back to the default one', async () => {
		const { rerender } = renderWindow();

		await fireEvent.change(select(), { target: { value: 'pipewire:headset' } });
		expect(onchoose).toHaveBeenLastCalledWith({ deviceId: 'pipewire:headset' });

		await rerender({ choices: choices({ deviceId: 'pipewire:headset' }) });
		expect(select().value).toBe('pipewire:headset');
		await fireEvent.change(select(), { target: { value: '' } });
		expect(onchoose).toHaveBeenLastCalledWith({ deviceId: null });
	});

	it('keeps a picked microphone that is gone in the list, marked', () => {
		renderWindow({
			microphone: { ...missing, deviceId: 'usb', deviceName: 'Studio microphone' },
			choices: choices({ deviceId: 'usb' })
		});

		expect(select().value).toBe('usb');
		expect(entries()).toContain('Studio microphone (missing)');
	});

	it('has the microphone that is open before the list of the audio host comes', () => {
		renderWindow({ devices: [], choices: choices({ deviceId: 'pipewire:desk' }) });

		expect(select().value).toBe('pipewire:desk');
		expect(entries()).toEqual(['Default', 'Desk microphone']);
	});

	it('tells two microphones with the same name apart', async () => {
		const twins = ['left', 'right'].map((id) => ({ id, name: 'USB microphone', isDefault: false }));
		renderWindow({ devices: twins, choices: choices({ deviceId: 'right' }) });

		expect(select().selectedIndex).toBe(2);
		await fireEvent.change(select(), { target: { value: 'left' } });

		expect(onchoose).toHaveBeenCalledExactlyOnceWith({ deviceId: 'left' });
	});

	it('stays as it is while its popup is open', async () => {
		const { rerender } = renderWindow();
		await fireEvent.mouseDown(select());
		await fireEvent.blur(window);

		await rerender({ devices: devices.slice(1) });
		expect(entries()).toHaveLength(3);

		await fireEvent.focus(window);
		expect(entries()).toEqual(['Default', 'Headset']);
	});
});

describe('The gain', () => {
	it('shows what is chosen and sets it at once', async () => {
		renderWindow({ choices: choices({ gainDb: 6.5 }) });
		expect(gain().valueAsNumber).toBe(6.5);
		expect(screen.getByTestId('microphone-gain')).toHaveTextContent('+6.5 dB');

		await fireEvent.input(gain(), { target: { value: '-12' } });

		expect(onchoose).toHaveBeenCalledExactlyOnceWith({ gainDb: -12 });
	});

	it('is silence at the bottom', async () => {
		const { rerender } = renderWindow();

		await fireEvent.input(gain(), { target: { value: '-40' } });
		expect(onchoose).toHaveBeenCalledExactlyOnceWith({ gainDb: null });

		await rerender({ choices: choices({ gainDb: null }) });
		expect(screen.getByTestId('microphone-gain')).toHaveTextContent('-inf');
	});

	it('goes back to 0 dB with its button or a double-click', async () => {
		renderWindow({ choices: choices({ gainDb: 6 }) });

		await fireEvent.click(screen.getByRole('button', { name: 'Gain back to 0 dB' }));
		await fireEvent.dblClick(gain());

		expect(onchoose.mock.calls).toEqual([[{ gainDb: 0 }], [{ gainDb: 0 }]]);
	});
});

it('lets the user hear himself, and stop it', async () => {
	const { rerender } = renderWindow();

	await fireEvent.click(screen.getByRole('button', { name: 'Hear yourself' }));
	expect(onchoose).toHaveBeenLastCalledWith({ selfMonitor: true });

	await rerender({ choices: choices({ selfMonitor: true }) });
	await fireEvent.click(screen.getByRole('button', { name: 'Stop hearing yourself' }));
	expect(onchoose).toHaveBeenLastCalledWith({ selfMonitor: false });
});

it('shows its level meter', () => {
	renderWindow({
		meter: createRawSnippet(() => ({ render: () => '<div data-testid="meter"></div>' }))
	});

	expect(screen.getByTestId('meter')).toBeInTheDocument();
});
