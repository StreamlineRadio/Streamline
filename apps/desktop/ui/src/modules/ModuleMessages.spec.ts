import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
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

const from = (name: string, ...open: ModuleMessage[]): Messages => ({
	moduleId: `com.alice.${name}`,
	name: { en: name },
	open
});

/** The cards from the top down, with the ones that only keep their place in brackets. */
const cards = () =>
	screen
		.queryAllByRole('group', { hidden: true })
		.map((card) => {
			const name = card.getAttribute('aria-label')!.replace('Message from ', '');
			return card.inert ? `(${name})` : name;
		})
		.reverse();

const column = () => screen.getByRole('region').firstElementChild!;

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
		vi.unstubAllGlobals();
	});

	/** jsdom has no layout: the e2e test of the app measures the places. */
	describe('the column', () => {
		const one = from('one', message(1));
		const two = from('two', message(2));
		const three = from('three', message(3));

		it('has the oldest card at the bottom, and puts each new one on top', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [two, one] });
			expect(cards()).toEqual(['two', 'one']);

			await rerender({ messagesByModule: [three, two, one] });
			expect(cards()).toEqual(['three', 'two', 'one']);

			const later = from('one', message(1), message(4));
			await rerender({ messagesByModule: [later, two, three] });
			expect(cards()).toEqual(['three', 'two', 'one']);
		});

		it('closes up when a module has no messages anymore', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [one, two] });

			await rerender({ messagesByModule: [two] });

			expect(cards()).toEqual(['two']);
		});

		it('keeps its places while the pointer is in it', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [one, two] });
			await fireEvent.pointerOver(screen.getByText('message 2'));

			await rerender({ messagesByModule: [two] });
			expect(cards()).toEqual(['two', '(one)']);

			const more = from('two', message(2), message(4));
			await rerender({ messagesByModule: [more, three] });
			expect(cards()).toEqual(['three', 'two', '(one)']);
			const cardOfTwo = screen.getByRole('group', { name: 'Message from two' });
			expect(within(cardOfTwo).getAllByRole('alert')).toHaveLength(1);
			expect(within(cardOfTwo).getByText('+1')).toBeInTheDocument();

			await fireEvent.pointerLeave(screen.getByText('message 2').closest('[role=presentation]')!);
			await fireEvent.pointerLeave(column());
			expect(cards()).toEqual(['three', 'two']);
			expect(within(cardOfTwo).getAllByRole('alert')).toHaveLength(2);
		});

		it('starts the time again of what is said again while the pointer is in it', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [one, two] });
			await fireEvent.pointerOver(screen.getByText('message 2'));

			vi.advanceTimersByTime(7_000);
			const again = from('one', message(1, { repeats: 1 }));
			await rerender({ messagesByModule: [again, two] });
			vi.advanceTimersByTime(7_999);

			expect(moduleMessageClose).not.toHaveBeenCalledWith('com.alice.one', 1);
		});

		it('lets go when the pointer moves elsewhere, as no pointerleave may come', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [one, two] });
			await fireEvent.pointerOver(screen.getByText('message 2'));
			await rerender({ messagesByModule: [two] });

			await fireEvent.pointerMove(screen.getByText('message 2'));
			expect(cards()).toEqual(['two', '(one)']);

			await fireEvent.pointerMove(document.body);
			expect(cards()).toEqual(['two']);
		});

		it('lets go once every card in it has closed', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [one] });
			await fireEvent.pointerOver(screen.getByText('message 1'));

			await rerender({ messagesByModule: [] });
			expect(cards()).toEqual([]);

			await rerender({ messagesByModule: [from('one', message(5))] });
			expect(shownTexts()).toEqual(['message 5']);
		});

		it('keeps its places while the keyboard focus is in it', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [one, two] });
			const [dismissTwo] = within(
				screen.getByRole('group', { name: 'Message from two' })
			).getAllByRole('button');
			dismissTwo.focus();
			await tick();

			await rerender({ messagesByModule: [two] });
			expect(cards()).toEqual(['two', '(one)']);

			dismissTwo.blur();
			await tick();
			expect(cards()).toEqual(['two']);
		});

		it('lets go of the focus when its message closes', async () => {
			const { rerender } = render(ModuleMessages, { messagesByModule: [one, two] });
			screen.getAllByRole('button', { name: 'Dismiss' })[0].focus();
			await tick();

			await rerender({ messagesByModule: [two] });

			expect(document.body).toHaveFocus();
			expect(cards()).toEqual(['two']);
		});

		it('shows the cards that fit in the window, and says how many modules wait', async () => {
			vi.stubGlobal('innerHeight', 500);
			const { rerender } = render(ModuleMessages, { messagesByModule: [one, two, three] });
			await tick();

			expect(cards()).toEqual(['two', 'one']);
			expect(screen.getByText('More modules: 1')).toBeInTheDocument();

			await rerender({ messagesByModule: [two, three] });
			expect(cards()).toEqual(['three', 'two']);
			expect(screen.queryByText(/More modules/)).not.toBeInTheDocument();
		});

		it('shows one card in a window with hardly any room', () => {
			vi.stubGlobal('innerHeight', 200);
			render(ModuleMessages, { messagesByModule: [one, two] });

			expect(cards()).toEqual(['one']);
		});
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
