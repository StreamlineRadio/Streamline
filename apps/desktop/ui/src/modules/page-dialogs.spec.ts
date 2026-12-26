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

	it('opens in a window of the system, which has no other dialogs', () => {
		dialogs = new PageDialogs('jingles-1', undefined);

		ask();

		expect(dialogs.current).toBeDefined();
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
		dialogs.end();
		open(3);
		expect(told.slice(1)).toEqual([refused(2, 'denied'), refused(3, 'denied')]);

		vi.advanceTimersByTime(1000);
		open(4);
		expect(dialogs.current).toBeDefined();
		vi.advanceTimersByTime(1000);
		dialogs.current!.answer('next');
		open(5);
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

		it('opens no other for some seconds, however often the page asks', () => {
			for (let time = 0; time < 19; time++) {
				ask(2);
				vi.advanceTimersByTime(100);
			}
			expect(told).toEqual(Array.from({ length: 19 }, () => refused(2, 'denied')));

			vi.advanceTimersByTime(100);
			ask(3);
			expect(dialogs.current).toBeDefined();
		});

		it('opens one as soon as the user has pressed in the page', async () => {
			pressesIn(true);
			await dialogs.hearPress(frame);

			ask(2);

			expect(dialogs.current).toBeDefined();
		});

		it('does not believe a page that says so itself', async () => {
			pressesIn(false);
			await dialogs.hearPress(frame);

			ask(2);

			expect(told).toEqual([refused(2, 'denied')]);
		});

		it('remembers it when the page opens again', () => {
			dialogs.end();

			ask(2);

			expect(told).toEqual([refused(2, 'denied')]);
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
