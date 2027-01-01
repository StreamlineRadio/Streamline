import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { OpenDialog } from './bindings';
import DialogHost from './DialogHost.svelte';

const { dialogAnswer, dialogShown } = vi.hoisted(() => ({
	dialogAnswer: vi.fn(),
	dialogShown: vi.fn()
}));

vi.mock('./bindings', () => ({ commands: { dialogAnswer, dialogShown } }));

const quitDialog = (overrides: Partial<OpenDialog> = {}): OpenDialog => ({
	id: 3,
	titleKey: 'quit_on_air_title',
	messageKey: 'quit_on_air_message',
	params: {},
	buttons: [
		{ choice: 'quit', labelKey: 'quit_on_air_quit', isDanger: false },
		{ choice: 'cancel', labelKey: 'quit_on_air_cancel', isDanger: false }
	],
	cancelChoice: 'cancel',
	isWarning: false,
	...overrides
});

describe('DialogHost', () => {
	beforeEach(() => {
		dialogAnswer.mockReset();
		dialogAnswer.mockResolvedValue(true);
		dialogShown.mockReset();
		dialogShown.mockResolvedValue(true);
	});

	it('shows nothing while no dialog is open', () => {
		render(DialogHost, { dialogs: [] });

		expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
	});

	it('shows the title, the message and the buttons in the language of the user', () => {
		render(DialogHost, { dialogs: [quitDialog()] });

		const dialog = screen.getByRole('dialog', { name: 'On air' });
		expect(dialog).toHaveTextContent('You are on air. Quit anyway?');
		expect(screen.getByRole('button', { name: 'Quit' })).toBeInTheDocument();
		expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
	});

	it('fills in what the message takes', () => {
		const messageKey = 'layout_switch_microphone_message';
		const params = { microphones: 'Microphone: Studio' };
		render(DialogHost, { dialogs: [quitDialog({ messageKey, params })] });

		expect(screen.getByRole('dialog')).toHaveTextContent(
			'A live microphone goes silent as soon as you switch (Microphone: Studio).'
		);
	});

	it('sets the message in the light text colour, as the host sits outside the root that sets it', () => {
		render(DialogHost, { dialogs: [quitDialog()] });

		expect(screen.getByText('You are on air. Quit anyway?')).toHaveClass('text-primary-100');
	});

	it('has the message of a warning in red', () => {
		render(DialogHost, { dialogs: [quitDialog({ isWarning: true })] });

		const message = screen.getByText('You are on air. Quit anyway?');
		expect(message).toHaveClass('text-danger-300');
		expect(message).not.toHaveClass('text-primary-100');
	});

	it('has a button that takes something away in red, and no other', () => {
		const buttons = [
			{ choice: 'quit', labelKey: 'quit_on_air_quit', isDanger: true },
			{ choice: 'cancel', labelKey: 'quit_on_air_cancel', isDanger: false }
		];
		render(DialogHost, { dialogs: [quitDialog({ buttons })] });

		expect(screen.getByRole('button', { name: 'Quit' })).toHaveClass('bg-danger-500');
		expect(screen.getByRole('button', { name: 'Cancel' })).not.toHaveClass('bg-danger-500');
	});

	it('tells the host it shows the dialog, once, and again for the next one', async () => {
		const { rerender } = render(DialogHost, { dialogs: [quitDialog()] });
		expect(dialogShown).toHaveBeenCalledExactlyOnceWith(3);

		await rerender({ dialogs: [quitDialog()] });
		expect(dialogShown).toHaveBeenCalledTimes(1);

		await rerender({ dialogs: [quitDialog({ id: 4 })] });
		expect(dialogShown).toHaveBeenLastCalledWith(4);
		expect(dialogShown).toHaveBeenCalledTimes(2);
	});

	it('tells the host nothing while no dialog is open', () => {
		render(DialogHost, { dialogs: [] });

		expect(dialogShown).not.toHaveBeenCalled();
	});

	it('answers with the choice of the button that was clicked', async () => {
		render(DialogHost, { dialogs: [quitDialog()] });

		await fireEvent.click(screen.getByRole('button', { name: 'Quit' }));

		expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(3, 'quit');
	});

	it('has the cancel button focused, so Enter does not quit', () => {
		render(DialogHost, { dialogs: [quitDialog()] });

		expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
	});

	it('answers with the cancel choice on Escape', async () => {
		render(DialogHost, { dialogs: [quitDialog()] });

		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(3, 'cancel');
	});

	it('answers with the cancel choice from the close button', async () => {
		render(DialogHost, { dialogs: [quitDialog()] });

		await fireEvent.click(screen.getByTitle('Close'));

		expect(dialogAnswer).toHaveBeenCalledExactlyOnceWith(3, 'cancel');
	});

	it('shows the first dialog and moves on to the next one when it is answered', async () => {
		const { rerender } = render(DialogHost, {
			dialogs: [quitDialog(), quitDialog({ id: 4, messageKey: 'other_message' })]
		});
		expect(screen.getAllByRole('dialog')).toHaveLength(1);
		expect(screen.getByRole('dialog')).toHaveTextContent('You are on air');

		await rerender({ dialogs: [quitDialog({ id: 4, messageKey: 'other_message' })] });

		expect(screen.getByRole('dialog')).toHaveTextContent('other_message');
	});

	it('shows a key that has no message as itself', () => {
		render(DialogHost, { dialogs: [quitDialog({ titleKey: 'no_such_message' })] });

		expect(screen.getByRole('dialog', { name: 'no_such_message' })).toBeInTheDocument();
	});

	it('keeps the dialog open when the host does not answer', async () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		dialogAnswer.mockRejectedValue(new Error('no IPC'));
		render(DialogHost, { dialogs: [quitDialog()] });

		await fireEvent.click(screen.getByRole('button', { name: 'Quit' }));
		await Promise.resolve();

		expect(screen.getByRole('dialog')).toBeInTheDocument();
		expect(warn).toHaveBeenCalled();
	});
});
