import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App.svelte';

const {
	appVersion,
	layoutActive,
	dialogAnswer,
	dialogShown,
	storeSubscribe,
	storeAck,
	settingsSet,
	librarySearch,
	subscriptions
} = vi.hoisted(() => ({
	appVersion: vi.fn(),
	layoutActive: vi.fn(),
	dialogAnswer: vi.fn(),
	dialogShown: vi.fn(),
	storeSubscribe: vi.fn(),
	storeAck: vi.fn(),
	settingsSet: vi.fn(),
	librarySearch: vi.fn(),
	subscriptions: [] as Array<{ onmessage: (messages: unknown[]) => void }[]>
}));

vi.mock('./lib/bindings', () => ({
	commands: {
		appVersion,
		layoutActive,
		dialogAnswer,
		dialogShown,
		storeSubscribe,
		storeAck,
		settingsSet,
		librarySearch
	}
}));
vi.mock('@tauri-apps/api/core', () => ({
	Channel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

const deckLayout = {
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
};

describe('App', () => {
	beforeEach(() => {
		appVersion.mockResolvedValue('1.2.3');
		layoutActive.mockResolvedValue(null);
		dialogAnswer.mockResolvedValue(true);
		dialogShown.mockResolvedValue(true);
		storeAck.mockResolvedValue(undefined);
		settingsSet.mockResolvedValue(null);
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
		layoutActive.mockResolvedValue(deckLayout);

		render(App);

		const moduleWindow = await screen.findByRole('region', { name: 'Deck A' });
		expect(screen.getByRole('main')).toContainElement(moduleWindow);
	});

	it('shows the deck in a deck window', async () => {
		layoutActive.mockResolvedValue(deckLayout);

		render(App);

		const moduleWindow = await screen.findByRole('region', { name: 'Deck A' });
		// The host published no deck, as it does without an audio engine.
		expect(within(moduleWindow).getByText(/No audio engine/)).toBeInTheDocument();
	});

	it('shows the library in a library window', async () => {
		librarySearch.mockResolvedValue({ songs: [], total: 0 });
		layoutActive.mockResolvedValue({
			...deckLayout,
			instances: [{ ...deckLayout.instances[0], moduleId: 'library', title: 'Library' }]
		});

		render(App);

		const moduleWindow = await screen.findByRole('region', { name: 'Library' });
		expect(await within(moduleWindow).findByText('No songs yet')).toBeInTheDocument();
	});

	it('fills the window with the theme background', () => {
		const { container } = render(App);

		expect(container.firstElementChild).toHaveClass('h-screen', 'w-screen', 'bg-primary-950');
	});

	describe('the snap windows switch', () => {
		const hostSends = async (messages: unknown[]) => {
			await vi.waitFor(() => expect(subscriptions).toHaveLength(1));
			subscriptions[0][0].onmessage(messages);
		};

		const settingsSnapshot = (snapWindows: boolean) => ({
			kind: 'snapshot',
			epoch: 1,
			seq: 1,
			entries: [
				{
					instance: 'host',
					interface: 'streamline:settings@1',
					state: { 'ui.snapWindows': snapWindows }
				}
			]
		});

		it('is on until the host says otherwise', () => {
			render(App);

			expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
		});

		it('shows the setting the host has', async () => {
			render(App);

			await hostSends([settingsSnapshot(false)]);

			await vi.waitFor(() =>
				expect(screen.getByRole('switch', { name: 'Snap windows' })).not.toBeChecked()
			);
		});

		it('switches the setting off and on in the host', async () => {
			render(App);
			await hostSends([settingsSnapshot(true)]);
			const snapSwitch = screen.getByRole('switch', { name: 'Snap windows' });

			await fireEvent.click(snapSwitch);
			expect(settingsSet).toHaveBeenLastCalledWith('ui.snapWindows', false);

			subscriptions[0][0].onmessage([
				{
					kind: 'patch',
					epoch: 1,
					seq: 2,
					instance: 'host',
					interface: 'streamline:settings@1',
					changes: { 'ui.snapWindows': false }
				}
			]);
			await vi.waitFor(() => expect(snapSwitch).not.toBeChecked());

			await fireEvent.click(snapSwitch);
			expect(settingsSet).toHaveBeenLastCalledWith('ui.snapWindows', true);
		});

		it('warns in the console and goes back to the setting when the host does not take the change', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			settingsSet.mockRejectedValue(new Error('no IPC'));
			render(App);
			const snapSwitch = screen.getByRole('switch', { name: 'Snap windows' });

			await fireEvent.click(snapSwitch);

			await vi.waitFor(() =>
				expect(warn).toHaveBeenCalledWith('cannot save the snap setting', new Error('no IPC'))
			);
			expect(snapSwitch).toBeChecked();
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
