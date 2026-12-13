import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App.svelte';

const {
	appVersion,
	layoutActive,
	dialogAnswer,
	dialogShown,
	toastClose,
	storeSubscribe,
	storeAck,
	subscriptions
} = vi.hoisted(() => ({
	appVersion: vi.fn(),
	layoutActive: vi.fn(),
	dialogAnswer: vi.fn(),
	dialogShown: vi.fn(),
	toastClose: vi.fn(),
	storeSubscribe: vi.fn(),
	storeAck: vi.fn(),
	subscriptions: [] as Array<{ onmessage: (messages: unknown[]) => void }[]>
}));

vi.mock('./lib/bindings', () => ({
	commands: {
		appVersion,
		layoutActive,
		dialogAnswer,
		dialogShown,
		toastClose,
		storeSubscribe,
		storeAck
	}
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
		toastClose.mockResolvedValue(undefined);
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

	describe('the toasts', () => {
		const loadFailed = {
			id: 5,
			kind: 'error',
			messageKey: 'deck_load_failed_missing',
			params: { file: 'jingle.mp3' },
			countdownMs: null,
			actionKey: null
		};

		const hostSends = async (messages: unknown[]) => {
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage(messages);
		};

		const toastsSnapshot = (seq: number, open: unknown[]) => ({
			kind: 'snapshot',
			epoch: 1,
			seq,
			entries: [{ instance: 'host', interface: 'streamline:toasts@1', state: { open } }]
		});

		it('shows no toast while the host has none open', async () => {
			render(App);

			await hostSends([toastsSnapshot(1, [])]);

			expect(screen.queryByRole('alert')).not.toBeInTheDocument();
		});

		it('shows the toast the host raised, and tells the host when it is dismissed', async () => {
			render(App);

			await hostSends([toastsSnapshot(1, [loadFailed])]);

			expect(await screen.findByRole('alert')).toHaveTextContent(
				"Couldn't load jingle.mp3: the file is missing."
			);
			await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
			expect(toastClose).toHaveBeenCalledExactlyOnceWith(5, false);
		});

		it('takes the toast off the screen when the host closes it', async () => {
			render(App);
			await hostSends([toastsSnapshot(1, [loadFailed])]);
			await screen.findByRole('alert');

			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: 2,
					instance: 'host',
					interface: 'streamline:toasts@1',
					changes: { open: [] }
				}
			]);

			await vi.waitFor(() => expect(screen.queryByRole('alert')).not.toBeInTheDocument());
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

		const hostSends = async (messages: unknown[]) => {
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage(messages);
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
