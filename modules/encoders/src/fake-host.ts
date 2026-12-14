import { within } from '@testing-library/svelte';
import { vi } from 'vitest';
import { SvelteMap } from 'svelte/reactivity';
import type { EncoderStatus, EncodersHost, SavedEncoder } from './types';

/** An `EncodersHost` for the component tests, with a reactive status per encoder. */
export function fakeHost(saved: SavedEncoder[] = []) {
	const statuses = new SvelteMap<string, EncoderStatus>();
	const host = {
		list: vi.fn<EncodersHost['list']>(async () => saved),
		save: vi.fn<EncodersHost['save']>(async () => null),
		remove: vi.fn<EncodersHost['remove']>(async () => null),
		start: vi.fn<EncodersHost['start']>(async () => null),
		stop: vi.fn<EncodersHost['stop']>(async () => undefined),
		storePassword: vi.fn<EncodersHost['storePassword']>(async () => 'keychain'),
		chooseFallback: vi.fn<EncodersHost['chooseFallback']>(async () => null),
		keepPasswordInMemory: vi.fn<EncodersHost['keepPasswordInMemory']>(async () => null),
		status: (encoderId: string) => statuses.get(encoderId)
	} satisfies EncodersHost;
	return { host, statuses };
}

export function savedEncoder(overrides: Partial<SavedEncoder> = {}): SavedEncoder {
	return {
		name: 'Main stream',
		encoderId: 'main',
		bitrateKbps: 128,
		sampleRate: 44100,
		channels: 2,
		host: 'radio.example',
		port: 8000,
		tls: false,
		mount: '/live',
		username: null,
		passwordRef: 'encoder:main',
		publicListing: false,
		streamName: null,
		description: null,
		genre: null,
		url: null,
		...overrides
	};
}

export function liveStatus(overrides: Partial<EncoderStatus> = {}): EncoderStatus {
	return {
		state: 'live',
		lastError: null,
		bytes: 1536,
		secondsEncoded: 3725,
		bitrateKbps: 128,
		listeners: null,
		dropoutsPcm: 24000,
		dropoutsNet: 0,
		bufferedSeconds: 0.2,
		...overrides
	};
}

export function fieldInput(container: HTMLElement, label: string): HTMLInputElement {
	const element = within(container).getByText(label).closest('label')?.querySelector('input');
	if (!element) throw new Error(`no input labelled ${label}`);
	return element;
}
