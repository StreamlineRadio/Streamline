import type { WindowDialogs } from '@streamline/components/internal';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HostMessage } from '../module-page/port-messages';
import { PageDialogs } from './page-dialogs.svelte';

const question = { text: 'Delete it?', confirm: 'Delete', cancel: 'Keep' };
const dialog = { title: 'Rename', width: 320, height: 160, value: { name: 'Intro' } };

describe('PageDialogs', () => {
	let isInFocus: boolean;
	let isOpen: boolean;
	let dialogs: PageDialogs;
	let told: HostMessage[];
	const tell = (message: HostMessage) => told.push(message);
	const ask = (id = 1) => dialogs.take({ id, kind: 'ask', question }, tell);
	const open = (id = 1) => dialogs.take({ id, kind: 'openDialog', dialog }, tell);
	const refused = (id: number, kind: string) => ({ kind: 'refused', id, error: { kind } });

	beforeEach(() => {
		vi.useFakeTimers();
		isInFocus = true;
		isOpen = false;
		told = [];
		const windowDialogs = {
			isInFocus: () => isInFocus,
			isOpen: () => isOpen
		} as WindowDialogs;
		dialogs = new PageDialogs('jingles-1', windowDialogs);
	});

	afterEach(() => {
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	it('has a question open until the user answers it', () => {
		ask();
		expect(dialogs.current).toMatchObject({ kind: 'question', question });
		expect(told).toEqual([]);

		dialogs.current!.answer(true);

		expect(dialogs.current).toBeUndefined();
		expect(told).toEqual([{ kind: 'answered', id: 1, value: true }]);
	});

	it('says no when the user closes a question, and nothing when the user closes a page', () => {
		ask(1);
		dialogs.current!.dismiss();
		vi.advanceTimersByTime(10_000);
		open(2);
		expect(dialogs.current).toMatchObject({ kind: 'page', dialog });
		dialogs.current!.dismiss();

		expect(told).toEqual([
			{ kind: 'answered', id: 1, value: false },
			{ kind: 'answered', id: 2, value: undefined }
		]);
	});

	it('answers once, whatever comes after it', () => {
		open(1);
		const first = dialogs.current!;
		vi.advanceTimersByTime(1000);
		first.answer('a');
		open(2);

		first.answer('b');
		first.dismiss();

		expect(told).toEqual([{ kind: 'answered', id: 1, value: 'a' }]);
		expect(dialogs.current).toBeDefined();
	});

	it('has one at a time, also when the window has another dialog', () => {
		open(1);
		ask(2);
		expect(told).toEqual([refused(2, 'busy')]);
		expect(dialogs.current).toMatchObject({ kind: 'page' });

		dialogs.current!.answer(undefined);
		isOpen = true;
		ask(3);

		expect(told.at(-1)).toEqual(refused(3, 'busy'));
		expect(dialogs.current).toBeUndefined();
	});

	it('opens none while the user works elsewhere, or sees nothing of the window', () => {
		isInFocus = false;
		ask(1);
		isInFocus = true;
		vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
		open(2);

		expect(told).toEqual([refused(1, 'denied'), refused(2, 'denied')]);
		expect(dialogs.current).toBeUndefined();
	});

	it('opens in a window of the system while the user works in that one', () => {
		const hasFocus = vi.spyOn(document, 'hasFocus').mockReturnValue(false);
		dialogs = new PageDialogs('jingles-1', undefined);

		ask(1);
		expect(told).toEqual([refused(1, 'denied')]);
		hasFocus.mockReturnValue(true);
		ask(2);

		expect(dialogs.current).toBeDefined();
	});

	describe('and the keyboard', () => {
		const frame = document.createElement('iframe');
		const takesKeyboard = () => dialogs.current!.takesKeyboard();

		it('is for the page, until the user works elsewhere', () => {
			open();
			expect(takesKeyboard()).toBe(true);

			isInFocus = false;

			expect(takesKeyboard()).toBe(false);
		});

		it('is not for a page that comes right after a question', () => {
			ask(1);
			dialogs.current!.answer(true);

			open(2);
			expect(takesKeyboard()).toBe(false);
			vi.advanceTimersByTime(1999);
			dialogs.current!.answer('next');
			open(3);
			expect(takesKeyboard()).toBe(false);
			vi.advanceTimersByTime(1000);
			dialogs.current!.answer('next');
			open(4);

			expect(takesKeyboard()).toBe(true);
		});

		it('is for the page again once the user has pressed in the window', async () => {
			vi.spyOn(frame, 'matches').mockReturnValue(true);
			ask(1);
			dialogs.current!.answer(true);
			await dialogs.hearPress(frame);

			open(2);

			expect(takesKeyboard()).toBe(true);
		});
	});

	it('goes on with the next one at once when the user answered the last', () => {
		ask(1);
		dialogs.current!.answer(true);

		open(2);

		expect(dialogs.current).toMatchObject({ kind: 'page' });
	});

	it('opens no more than one a second for a page that keeps closing them itself', () => {
		open(1);
		dialogs.current!.answer('next');
		open(2);
		vi.advanceTimersByTime(999);
		expect(dialogs.current).toBeUndefined();
		vi.advanceTimersByTime(1);
		expect(dialogs.current).toBeDefined();

		dialogs.end();
		open(3);
		expect(dialogs.current).toBeUndefined();
		vi.advanceTimersByTime(1000);
		expect(dialogs.current).toBeDefined();
		vi.advanceTimersByTime(1000);
		dialogs.current!.answer('next');
		open(4);
		expect(dialogs.current).toBeDefined();
	});

	describe('after the user closed one', () => {
		const frame = document.createElement('iframe');
		const pressesIn = (isIn: boolean) => vi.spyOn(frame, 'matches').mockReturnValue(isIn);

		beforeEach(() => {
			ask(1);
			dialogs.current!.dismiss();
			told = [];
		});

		it('opens the next one when some seconds are over, however often the page asks', () => {
			for (let id = 2; id < 21; id++) {
				ask(id);
				vi.advanceTimersByTime(100);
			}
			expect(dialogs.current).toBeUndefined();
			expect(told).toEqual(Array.from({ length: 18 }, (_, index) => refused(index + 3, 'busy')));

			vi.advanceTimersByTime(100);
			expect(dialogs.current).toBeDefined();
			dialogs.current!.answer(true);

			expect(told.at(-1)).toEqual({ kind: 'answered', id: 2, value: true });
		});

		it('opens one at once when the user has pressed in the page', async () => {
			pressesIn(true);
			await dialogs.hearPress(frame);

			ask(2);

			expect(dialogs.current).toBeDefined();
		});

		it('opens one that waits as soon as it knows of the press, and only once', async () => {
			pressesIn(true);
			ask(2);
			expect(dialogs.current).toBeUndefined();

			await dialogs.hearPress(frame);

			expect(dialogs.current).toBeDefined();
			dialogs.current!.answer(true);
			vi.advanceTimersByTime(5000);
			expect(dialogs.current).toBeUndefined();
		});

		it('does not believe a page that says so itself', async () => {
			pressesIn(false);
			await dialogs.hearPress(frame);

			ask(2);

			vi.advanceTimersByTime(1999);
			expect(dialogs.current).toBeUndefined();
		});

		it('remembers it when the page opens again, and forgets what that one asked', () => {
			ask(2);
			dialogs.end();
			vi.advanceTimersByTime(1000);
			ask(3);
			vi.advanceTimersByTime(999);
			expect(dialogs.current).toBeUndefined();

			vi.advanceTimersByTime(1);
			dialogs.current!.answer(true);

			expect(told).toEqual([{ kind: 'answered', id: 3, value: true }]);
		});

		it('opens none when the user has gone to another window by then', () => {
			ask(2);
			isInFocus = false;

			vi.advanceTimersByTime(2000);

			expect(dialogs.current).toBeUndefined();
			expect(told).toEqual([refused(2, 'denied')]);
		});

		it('opens none when the window has another dialog by then', () => {
			ask(2);
			isOpen = true;

			vi.advanceTimersByTime(2000);

			expect(told).toEqual([refused(2, 'busy')]);
		});
	});

	it('goes with the page that opened it, without an answer', () => {
		open(1);
		const { current } = dialogs;

		dialogs.end();
		current!.answer('late');

		expect(dialogs.current).toBeUndefined();
		expect(told).toEqual([]);
	});

	describe('and characters that nobody sees', () => {
		const asks = (changes: Partial<typeof question & { title: string }>) =>
			dialogs.take({ id: 1, kind: 'ask', question: { ...question, ...changes } }, tell);
		const problem = (text: string) => [
			{ kind: 'refused', id: 1, error: { kind: 'wrongPayload', problem: text } }
		];

		it('leaves them out of every text, such as one with the title of a song', () => {
			const song = 'Take On\u{200b} Me\u{202e}';
			asks({
				title: `Delete ${song}`,
				text: `Delete "${song}"?`,
				confirm: `Delete ${song}`,
				cancel: `Keep\t${song}`
			});

			expect(dialogs.current).toMatchObject({
				question: {
					title: 'Delete Take On Me',
					text: 'Delete "Take On Me"?',
					confirm: 'Delete Take On Me',
					cancel: 'Keep Take On Me'
				}
			});
		});

		it('leaves them out of the title of a page too', () => {
			const titled = { ...dialog, title: 'Rename\u{202c}' };
			dialogs.take({ id: 1, kind: 'openDialog', dialog: titled }, tell);

			expect(dialogs.current).toMatchObject({ dialog: { title: 'Rename' } });
		});

		it('keeps lines in the text of a question only, and any language', () => {
			asks({
				title: 'می\u{200c}خواهم',
				text: 'Delete it?\n\nIt is gone\u{200b}\nthen.',
				confirm: 'Delete\nit'
			});

			expect(dialogs.current).toMatchObject({
				question: {
					title: 'می\u{200c}خواهم',
					text: 'Delete it?\n\nIt is gone\nthen.',
					confirm: 'Delete it'
				}
			});
		});

		it.each(['title', 'text', 'confirm', 'cancel'])('refuses a %s with nothing left', (name) => {
			for (const nothing of ['', ' ', '\u{200b}', '\n\u{202e} ']) {
				told = [];
				asks({ [name]: nothing });

				expect(told).toEqual(problem(`${name} is empty`));
				expect(dialogs.current).toBeUndefined();
			}
		});
	});

	it('cuts texts that are too long', () => {
		const long = 'x'.repeat(5000);
		dialogs.take(
			{ id: 1, kind: 'ask', question: { title: long, text: long, confirm: long, cancel: long } },
			tell
		);

		const { current } = dialogs;
		if (current?.kind !== 'question') throw new Error('no question');
		const { title, text, confirm, cancel } = current.question;
		expect([title, text, confirm, cancel].map((shown) => shown?.length)).toEqual([
			100, 1000, 40, 40
		]);
		expect(text.endsWith('x…')).toBe(true);
	});
});
