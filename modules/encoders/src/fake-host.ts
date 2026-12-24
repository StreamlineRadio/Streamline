import { within } from '@testing-library/svelte';
import { vi } from 'vitest';
import { SvelteMap } from 'svelte/reactivity';
import { serverOf } from './server';
import type { EncoderStatus, EncodersHost, SavedEncoder } from './types';

/** An `EncodersHost` for the component tests, with a reactive status per encoder. */
export function fakeHost(saved: SavedEncoder[] = []) {
	const statuses = new SvelteMap<string, EncoderStatus>();
	const levels = new SvelteMap<'master', readonly [number, number]>();
	const host = {
		list: vi.fn<EncodersHost['list']>(async () => saved),
		save: vi.fn<EncodersHost['save']>(async () => null),
		remove: vi.fn<EncodersHost['remove']>(async () => null),
		start: vi.fn<EncodersHost['start']>(async () => true),
		stop: vi.fn<EncodersHost['stop']>(async () => undefined),
		storePassword: vi.fn<EncodersHost['storePassword']>(async () => 'keychain'),
		// The password of every encoder is stored for the server of `savedEncoder()`.
		passwordServer: vi.fn<EncodersHost['passwordServer']>(async () => serverOf(savedEncoder())),
		usePasswordForServer: vi.fn<EncodersHost['usePasswordForServer']>(async () => true),
		cancelPasswordForServer: vi.fn<EncodersHost['cancelPasswordForServer']>(async () => null),
		chooseFallback: vi.fn<EncodersHost['chooseFallback']>(async () => null),
		keepPasswordInMemory: vi.fn<EncodersHost['keepPasswordInMemory']>(async () => null),
		status: (encoderId: string) => statuses.get(encoderId),
		masterLevel: () => levels.get('master') ?? ([0, 0] as const)
	} satisfies EncodersHost;
	return { host, statuses, levels };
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
		hasBeenLive: true,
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

/**
 * Where each element sits in the markup, as the path of child indexes from `root`, apart from what
 * is inside a `data-slot` or a button: a slot is where a message, a count or a badge comes and goes. jsdom has
 * no layout, so this is what a state change can move; the e2e of the app measures the real
 * positions. An element that is pushed along, appears or goes shows up as a difference.
 */
export function places(root: HTMLElement): string[] {
	const found: string[] = [];
	const walk = (element: Element, path: number[]) => {
		const slot = element.getAttribute('data-slot');
		found.push(`${slot ? `slot ${slot}` : element.tagName.toLowerCase()} ${path.join('.')}`);
		if (slot || element.tagName === 'BUTTON') return;
		[...element.children].forEach((child, index) => walk(child, [...path, index]));
	};
	[...root.children].forEach((child, index) => walk(child, [index]));
	return found;
}
