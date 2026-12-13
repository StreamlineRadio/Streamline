import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App.svelte';

const {
	appVersion,
	layoutActive,
	dialogAnswer,
	dialogShown,
	storeSubscribe,
	storeAck,
	subscriptions
} = vi.hoisted(() => ({
	appVersion: vi.fn(),
	layoutActive: vi.fn(),
	dialogAnswer: vi.fn(),
	dialogShown: vi.fn(),
	storeSubscribe: vi.fn(),
	storeAck: vi.fn(),
	subscriptions: [] as Array<{ onmessage: (messages: unknown[]) => void }[]>
}));

vi.mock('./lib/bindings', () => ({
	commands: { appVersion, layoutActive, dialogAnswer, dialogShown, storeSubscribe, storeAck }
}));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

describe('App', () => {
	beforeEach(() => {
		appVersion.mockResolvedValue('1.2.3');
		layoutActive.mockResolvedValue(null);
		dialogAnswer.mockResolvedValue(true);
		dialogShown.mockResolvedValue(true);
		storeAck.mockResolvedValue(undefined);
		subscriptions.length = 0;
		storeSubscribe.mockImplementation(async (onMessage, onLive) => {
			subscriptions.push([onMessage, onLive]);
		});
	});

	it('shows the app name', () => {
		render(App);

		expect(screen.getByRole('heading', { name: 'Streamline' })).toBeInTheDocument();
	});

	it('shows the version from Rust in the status bar', async () => {
		render(App);

		expect(await screen.findByText(/v1\.2\.3/)).toBeInTheDocument();
		expect(screen.getByText('0 encoders active')).toBeInTheDocument();
	});

	it('leaves the version out when Rust does not answer', async () => {
		appVersion.mockRejectedValue(new Error('no IPC'));
		const unhandledRejection = vi.fn();
		process.on('unhandledRejection', unhandledRejection);

		const { container } = render(App);
		await new Promise((resolve) => setTimeout(resolve, 0));
		process.off('unhandledRejection', unhandledRejection);

		expect(unhandledRejection).not.toHaveBeenCalled();
		expect(container.textContent).not.toMatch(/\bv\b/);
	});

	it('shows the module windows of the active layout above the status bar', async () => {
		layoutActive.mockResolvedValue({
			id: 'main',
			name: 'Main',
			isActive: true,
			createdAt: 0,
			updatedAt: 0,
			instances: [
				{
					id: 'deck-a',
					moduleId: 'deck',
					title: 'Deck A',
					x: 10,
					y: 10,
					width: 300,
					height: 200,
					zIndex: 1,
					minimized: false,
					settingsJson: '{}'
				}
			]
		});

		render(App);

		const moduleWindow = await screen.findByRole('region', { name: 'Deck A' });
		expect(screen.getByRole('main')).toContainElement(moduleWindow);
	});

	it('fills the window with the theme background', () => {
		const { container } = render(App);

		expect(container.firstElementChild).toHaveClass('h-screen', 'w-screen', 'bg-primary-950');
	});

	const hostSends = async (messages: unknown[]) => {
		await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
		subscriptions[0][0].onmessage(messages);
	};

	describe('the on-air indicator', () => {
		const onAirSnapshot = (seq: number, active: boolean) => ({
			kind: 'snapshot',
			epoch: 1,
			seq,
			entries: [{ instance: 'host', interface: 'streamline:on-air@1', state: { active } }]
		});

		it('says off air before the host has said anything', () => {
			render(App);

			expect(screen.getByText('OFF AIR')).toBeInTheDocument();
		});

		it('says off air while the host says nothing is on air', async () => {
			render(App);

			await hostSends([onAirSnapshot(1, false)]);

			expect(screen.getByText('OFF AIR')).toBeInTheDocument();
		});

		it('says on air while the host says the app is on air', async () => {
			render(App);

			await hostSends([onAirSnapshot(1, true)]);

			await screen.findByText('ON AIR');
		});

		it('follows the host on and off air', async () => {
			render(App);
			await hostSends([onAirSnapshot(1, false)]);
			const patch = (seq: number, active: boolean) => ({
				kind: 'patch',
				epoch: 1,
				seq,
				instance: 'host',
				interface: 'streamline:on-air@1',
				changes: { active }
			});

			subscriptions[0][0].onmessage([patch(2, true)]);
			await screen.findByText('ON AIR');

			subscriptions[0][0].onmessage([patch(3, false)]);
			await screen.findByText('OFF AIR');
		});
	});

	describe('the quit dialog', () => {
		const quitDialog = {
			id: 0,
			titleKey: 'quit_on_air_title',
			messageKey: 'quit_on_air_message',
			buttons: [
				{ choice: 'quit', labelKey: 'quit_on_air_quit' },
				{ choice: 'cancel', labelKey: 'quit_on_air_cancel' }
			],
			cancelChoice: 'cancel'
		};

		const dialogsSnapshot = (seq: number, open: unknown[]) => ({
			kind: 'snapshot',
			epoch: 1,
			seq,
			entries: [{ instance: 'host', interface: 'streamline:dialogs@1', state: { open } }]
		});

		it('asks nothing while the host has no dialog open', async () => {
			render(App);

			await hostSends([dialogsSnapshot(1, [])]);

			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});

		it('shows the dialog the host opened, and answers it with the button that was clicked', async () => {
			render(App);

			await hostSends([dialogsSnapshot(1, [quitDialog])]);

			expect(await screen.findByRole('dialog', { name: 'On air' })).toHaveTextContent(
				'You are on air. Quit anyway?'
			);
			await fireEvent.click(screen.getByRole('button', { name: 'Quit' }));
			expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(0, 'quit');
		});

		it('closes the dialog when the host takes it off the list', async () => {
			render(App);
			await hostSends([dialogsSnapshot(1, [quitDialog])]);
			await screen.findByRole('dialog');

			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: 2,
					instance: 'host',
					interface: 'streamline:dialogs@1',
					changes: { open: [] }
				}
			]);

			await vi.waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
		});

		it('still shows the app when the host store cannot be reached', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			storeSubscribe.mockRejectedValue(new Error('no IPC'));

			render(App);

			expect(screen.getByRole('heading', { name: 'Streamline' })).toBeInTheDocument();
			await vi.waitFor(() => expect(warn).toHaveBeenCalled());
		});
	});
});
