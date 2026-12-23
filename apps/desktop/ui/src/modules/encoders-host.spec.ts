import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { LiveValue, StoreMessage } from '../lib/bindings';
import { HostStore } from '../lib/store.svelte';
import { encodersHost } from './encoders-host';

const { storeSubscribe, storeAck } = vi.hoisted(() => ({
	storeSubscribe: vi.fn(),
	storeAck: vi.fn()
}));

vi.mock('../lib/bindings', () => ({ commands: { storeSubscribe, storeAck } }));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

const METERS = 'streamline:meters@1';

describe('the master level of the encoders host', () => {
	let seq: number;
	let hostSends: (messages: StoreMessage[]) => Promise<void>;
	let hostSendsLive: (values: LiveValue[]) => Promise<void>;

	const snapshot = (entries: { instance: string; interface: string; state: object }[]) =>
		({ kind: 'snapshot', epoch: 1, seq: ++seq, entries }) as StoreMessage;

	const connect = async () => {
		const store = new HostStore();
		await store.connect();
		const [onMessage, onLive] = storeSubscribe.mock.calls.at(-1) as [
			{ onmessage: (messages: StoreMessage[]) => void },
			{ onmessage: (values: LiveValue[]) => void }
		];
		hostSends = async (messages) => {
			onMessage.onmessage(messages);
			await tick();
		};
		hostSendsLive = async (values) => {
			onLive.onmessage(values);
			await tick();
		};
		return encodersHost(store);
	};

	beforeEach(() => {
		seq = 0;
		storeSubscribe.mockReset().mockResolvedValue(undefined);
		storeAck.mockReset().mockResolvedValue(undefined);
	});

	it('is silent while the host has no master meter', async () => {
		const host = await connect();

		expect(host.masterLevel()).toEqual([0, 0]);
	});

	it('is the RMS of the master meter, as the host sends it live', async () => {
		const host = await connect();
		await hostSends([
			snapshot([{ instance: 'master', interface: METERS, state: { peak: [0, 0], rms: [0, 0] } }])
		]);

		await hostSendsLive([
			{ instance: 'master', interface: METERS, field: 'rms', value: [0.5, 0.1] }
		]);

		expect(host.masterLevel()).toEqual([0.5, 0.1]);
	});

	it('ignores the meter of another node', async () => {
		const host = await connect();

		await hostSends([
			snapshot([{ instance: 'node-1', interface: METERS, state: { peak: [1, 1], rms: [1, 1] } }])
		]);

		expect(host.masterLevel()).toEqual([0, 0]);
	});

	it('is silent for levels it cannot read', async () => {
		const host = await connect();

		await hostSends([
			snapshot([{ instance: 'master', interface: METERS, state: { peak: 'loud', rms: [1] } }])
		]);

		expect(host.masterLevel()).toEqual([0, 0]);
	});
});
