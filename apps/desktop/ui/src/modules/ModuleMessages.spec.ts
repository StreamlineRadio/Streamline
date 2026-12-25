import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModuleMessage, ModuleMessages as Messages } from '../lib/bindings';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import ModuleMessages from './ModuleMessages.svelte';

const { moduleMessageClose } = vi.hoisted(() => ({ moduleMessageClose: vi.fn() }));

vi.mock('../lib/bindings', () => ({ commands: { moduleMessageClose } }));

const JINGLES = 'com.alice.jingles';

const message = (id: number, overrides: Partial<ModuleMessage> = {}): ModuleMessage => ({
	id,
	kind: 'info',
	text: `message ${id}`,
	countdownMs: 8_000,
	repeats: 0,
	...overrides
});

const jingles = (...open: ModuleMessage[]): Messages => ({
	moduleId: JINGLES,
	name: { en: 'Jingles', nl: 'Deuntjes' },
	open
});

const shownTexts = () => screen.queryAllByRole('alert').map((alert) => alert.textContent?.trim());

describe('ModuleMessages', () => {
	beforeEach(() => {
		vi.useFakeTimers();
		moduleMessageClose.mockReset();
		moduleMessageClose.mockResolvedValue(undefined);
	});

	afterEach(() => {
		vi.useRealTimers();
		overwriteGetLocale(() => 'en');
	});

	it('shows nothing while no module says something', () => {
		render(ModuleMessages, { messagesByModule: [] });

		expect(screen.queryByRole('group')).not.toBeInTheDocument();
		expect(screen.queryByRole('alert')).not.toBeInTheDocument();
	});

	it('says which module each message is from, by its name and by its id', () => {
		const wall: Messages = {
			moduleId: 'com.bob.wall',
			name: { en: 'Streamline' },
			open: [message(2, { text: 'Your stream has stopped.' })]
		};
		render(ModuleMessages, { messagesByModule: [jingles(message(1)), wall] });

		const fromJingles = screen.getByRole('group', { name: 'Message from Jingles' });
		expect(within(fromJingles).getByText(JINGLES)).toBeInTheDocument();
		expect(within(fromJingles).getByRole('alert')).toHaveTextContent('message 1');
		const fromWall = screen.getByRole('group', { name: 'Message from Streamline' });
		expect(within(fromWall).getByText('com.bob.wall')).toBeInTheDocument();
		expect(within(fromWall).getByRole('alert')).toHaveTextContent('Your stream has stopped.');
	});

	it('has the name in the language of the user', () => {
		overwriteGetLocale(() => 'nl');
		render(ModuleMessages, { messagesByModule: [jingles(message(1))] });

		expect(screen.getByRole('group', { name: 'Bericht van Deuntjes' })).toBeInTheDocument();
	});

	it('shows the text as it is, never as HTML', () => {
		const text = '<img src="x" onerror="alert(1)"> <b>bold</b>';
		const { container } = render(ModuleMessages, {
			messagesByModule: [jingles(message(1, { text }))]
		});

		expect(screen.getByRole('alert')).toHaveTextContent(text);
		expect(container.querySelector('img, b')).toBeNull();
	});

	it('shows the 3 newest of a module, and counts the others', () => {
		render(ModuleMessages, {
			messagesByModule: [jingles(...[1, 2, 3, 4, 5].map((id) => message(id)))]
		});

		expect(shownTexts()).toEqual(['message 5', 'message 4', 'message 3']);
		expect(screen.getByText('+2')).toBeInTheDocument();
	});

	it('closes a message when the user does, and when its time is over', async () => {
		render(ModuleMessages, {
			messagesByModule: [jingles(message(1), message(2, { countdownMs: 15_000 }))]
		});

		vi.advanceTimersByTime(7_999);
		expect(moduleMessageClose).not.toHaveBeenCalled();
		vi.advanceTimersByTime(1);
		expect(moduleMessageClose.mock.calls).toEqual([[JINGLES, 1]]);

		const [newest] = screen.getAllByRole('button', { name: 'Dismiss' });
		await fireEvent.click(newest);
		expect(moduleMessageClose).toHaveBeenLastCalledWith(JINGLES, 2);
	});

	it('starts the time of a message again when the module says it again', async () => {
		const { rerender } = render(ModuleMessages, { messagesByModule: [jingles(message(1))] });

		vi.advanceTimersByTime(7_000);
		await rerender({ messagesByModule: [jingles(message(1, { repeats: 1 }))] });
		vi.advanceTimersByTime(7_000);
		expect(moduleMessageClose).not.toHaveBeenCalled();
		vi.advanceTimersByTime(1_000);
		expect(moduleMessageClose).toHaveBeenCalledOnce();
	});
});
