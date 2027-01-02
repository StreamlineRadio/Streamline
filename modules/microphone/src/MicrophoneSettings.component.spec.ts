import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { readMicrophoneChoices, type MicrophoneChoices } from './microphone-choices';
import MicrophoneSettings from './MicrophoneSettings.svelte';

const localOutputs = [
	{ id: 'output-a', title: 'Local Output - Speakers' },
	{ id: 'output-b', title: 'Local Output - Headphones' }
];

const onunsaved = vi.fn<(unsaved: boolean) => void>();
const onsave = vi.fn<(changes: Partial<MicrophoneChoices>) => Promise<unknown>>();
const oncancel = vi.fn();

const renderPage = (
	settings: Record<string, unknown> = {},
	props: Partial<Parameters<typeof MicrophoneSettings>[1]> = {}
) =>
	render(MicrophoneSettings, {
		choices: readMicrophoneChoices(settings),
		channelCount: 2,
		localOutputs,
		onunsaved,
		onsave,
		oncancel,
		...props
	});

const list = (name: string) => screen.getByRole('combobox', { name }) as HTMLSelectElement;
const entries = (name: string) =>
	[...list(name).options].map((option) => option.textContent?.trim());
const save = () => fireEvent.click(screen.getByRole('button', { name: 'Save' }));

async function pick(name: string, entry: string) {
	const option = [...list(name).options].find(({ textContent }) => textContent?.trim() === entry);
	if (!option) throw new Error(`no entry ${entry}`);
	await fireEvent.change(list(name), { target: { value: option.value } });
}

const CHANNELS = 'Channels';
const BUFFER = /^Buffer/;
const HEAR = /^Hear yourself The button|^Hear yourself All/;

beforeEach(() => {
	onunsaved.mockReset();
	onsave.mockReset().mockResolvedValue(undefined);
	oncancel.mockReset();
});

describe('The channels', () => {
	it('can each be on both sides, or be a stereo pair', () => {
		renderPage({}, { channelCount: 4 });

		expect(entries(CHANNELS)).toEqual([
			'Channel 1, on both sides',
			'Channel 2, on both sides',
			'Channel 3, on both sides',
			'Channel 4, on both sides',
			'Channels 1 and 2, as stereo',
			'Channels 3 and 4, as stereo'
		]);
	});

	it('has no pair for a microphone with one channel', () => {
		renderPage({}, { channelCount: 1 });

		expect(entries(CHANNELS)).toEqual(['Channel 1, on both sides']);
	});

	it('keeps the picked ones in the list while the microphone is gone', () => {
		renderPage({ channels: [4, 5] }, { channelCount: null });

		expect(list(CHANNELS).selectedOptions[0]).toHaveTextContent('Channels 5 and 6, as stereo');
	});
});

it('saves what changed, and nothing else', async () => {
	renderPage();
	expect(onunsaved).toHaveBeenLastCalledWith(false);

	await pick(CHANNELS, 'Channels 1 and 2, as stereo');
	await fireEvent.change(screen.getByLabelText(BUFFER), { target: { value: '64' } });
	expect(onunsaved).toHaveBeenLastCalledWith(true);
	await save();

	expect(onsave).toHaveBeenCalledExactlyOnceWith({ channels: [0, 1], bufferFrames: 64 });
});

it('shows what the buffers come to in time', () => {
	renderPage();

	const buffer = screen.getByLabelText(BUFFER) as HTMLSelectElement;
	expect([...buffer.options].map(({ textContent }) => textContent?.trim())).toEqual([
		'64 frames (1.3 ms)',
		'128 frames (2.7 ms)',
		'256 frames (5.3 ms)'
	]);
	expect(buffer.selectedIndex).toBe(2);
});

it('hears yourself all the time until the user picks otherwise', async () => {
	renderPage();
	const hear = screen.getAllByLabelText(HEAR)[0] as HTMLSelectElement;
	expect(hear.selectedOptions[0]).toHaveTextContent('All the time');

	await fireEvent.change(hear, { target: { value: hear.options[1].value } });
	await save();

	expect(onsave).toHaveBeenCalledExactlyOnceWith({ selfMonitorOnlyOnAir: true });
});

describe('The Local Output to hear yourself in', () => {
	const OUTPUT = 'Hear yourself in';

	it('is the first one until another is picked', async () => {
		renderPage();
		expect(entries(OUTPUT)).toEqual([
			'The first Local Output',
			'Local Output - Speakers',
			'Local Output - Headphones'
		]);
		expect(list(OUTPUT).selectedIndex).toBe(0);

		await pick(OUTPUT, 'Local Output - Headphones');
		await save();

		expect(onsave).toHaveBeenCalledExactlyOnceWith({ monitorOutput: 'output-b' });
	});

	it('goes back to the first one', async () => {
		renderPage({ monitorOutput: 'output-b' });

		await pick(OUTPUT, 'The first Local Output');
		await save();

		expect(onsave).toHaveBeenCalledExactlyOnceWith({ monitorOutput: null });
	});

	it('says that the picked one is closed', () => {
		renderPage({ monitorOutput: 'output-c' });

		expect(list(OUTPUT).selectedOptions[0]).toHaveTextContent('A Local Output that is closed');
	});
});

it('says that it is not saved, in the room that it had for it', async () => {
	onsave.mockRejectedValue(new Error('no disk'));
	renderPage();
	expect(screen.getByRole('alert').textContent?.trim()).toBe('');

	await pick(CHANNELS, 'Channel 2, on both sides');
	await save();

	await vi.waitFor(() =>
		expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the settings. Try again.")
	);
});

it('leaves everything as it was on Cancel', async () => {
	renderPage();
	await pick(CHANNELS, 'Channel 2, on both sides');

	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

	expect(oncancel).toHaveBeenCalledOnce();
	expect(onsave).not.toHaveBeenCalled();
});
