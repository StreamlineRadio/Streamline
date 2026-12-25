import { clearMocks, mockConvertFileSrc, mockIPC } from '@tauri-apps/api/mocks';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreUpdate } from './lib/bindings';
import PopOut from './PopOut.svelte';

const { storeAck, storeSubscribe } = vi.hoisted(() => ({
	storeAck: vi.fn(() => Promise.resolve()),
	storeSubscribe: vi.fn()
}));

vi.mock('./lib/bindings', () => ({ commands: { storeAck, storeSubscribe } }));

const MODULE_ID = 'com.alice.jingles';

/** The page of the module at its end of the port, once the window around it runs the module. */
async function openPage() {
	storeSubscribe.mockImplementation(async (onUpdate) => {
		const state = { status: 'running', available: true, run: 1, instanceId: MODULE_ID };
		const entry = { instance: 'jingles-1', interface: 'streamline:module@1', state };
		const update = {
			messages: [{ kind: 'snapshot', epoch: 1, seq: 0, entries: [entry] }],
			live: []
		} as unknown as StoreUpdate;
		onUpdate.onmessage(update);
	});
	render(PopOut, { windowId: 'jingles-1', moduleId: MODULE_ID });
	const frame = await screen.findByTitle<HTMLIFrameElement>(MODULE_ID);
	const { port1, port2 } = new MessageChannel();
	const received: unknown[] = [];
	port1.onmessage = ({ data }) => received.push(data);
	const source = frame.contentWindow;
	const data = { moduleId: MODULE_ID, event: 'opened' };
	window.dispatchEvent(new MessageEvent('message', { source, data, ports: [port2] }));
	await tick();
	return { port: port1, received };
}

describe('PopOut', () => {
	beforeEach(() => {
		mockIPC(() => undefined);
		mockConvertFileSrc('linux');
	});

	afterEach(() => {
		clearMocks();
		document.documentElement.removeAttribute('style');
	});

	it('tells the module which instance is behind its window, and the theme and language of the app', async () => {
		document.documentElement.style.setProperty('--color-primary-900', '#243741');

		const { received } = await openPage();

		const theme = { '--color-primary-900': '#243741' };
		await vi.waitFor(() =>
			expect(received).toEqual([
				{ kind: 'connected', instanceId: MODULE_ID, language: 'en', theme }
			])
		);
	});

	it('shows the messages of the module, and keeps one that lasts behind an icon', async () => {
		const { port } = await openPage();
		const toast = { kind: 'error', text: 'The jingles are gone.', lasting: true };
		port.postMessage(JSON.stringify({ id: 1, kind: 'showToast', toast }));

		expect(await screen.findByText('The jingles are gone.')).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: /hide/i }));
		expect(screen.queryByText('The jingles are gone.')).not.toBeInTheDocument();

		await fireEvent.click(screen.getByRole('button', { name: /problem/i }));
		expect(screen.getByText('The jingles are gone.')).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: /problem/i })).not.toBeInTheDocument();

		port.postMessage(JSON.stringify({ id: 1, kind: 'closeToast' }));
		await vi.waitFor(() =>
			expect(screen.queryByText('The jingles are gone.')).not.toBeInTheDocument()
		);
	});
});
