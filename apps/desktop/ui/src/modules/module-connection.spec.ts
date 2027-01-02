import { clearMocks, mockConvertFileSrc } from '@tauri-apps/api/mocks';
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest';
import type { StoreMessage, StoreUpdate } from '../lib/bindings';
import type { HostStore } from '../lib/store.svelte';
import { MeterCanvas } from '../meters/meter-canvas';
import type { HostMessage, PageRequest } from '../module-page/port-messages';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import type { PageOfDialog } from '../windows/page-in-dialog';
import type { PageSettings } from '../windows/window-settings';
import { ModuleConnection } from './module-connection';
import { PageDialogs } from './page-dialogs.svelte';

const { commands, FakeChannel } = vi.hoisted(() => ({
	commands: {
		moduleRpc: vi.fn(),
		moduleSubscribe: vi.fn(),
		moduleAck: vi.fn(),
		moduleUnsubscribe: vi.fn(),
		moduleNameWindow: vi.fn(),
		moduleEngineNow: vi.fn()
	},
	FakeChannel: class {
		onmessage: (payload: unknown) => void = () => {};
	}
}));

vi.mock('../lib/bindings', () => ({ commands }));
vi.mock('@tauri-apps/api/core', async (original) => ({
	...(await original<object>()),
	Channel: FakeChannel
}));

const DECK = 'streamline:deck@1';
const QUESTION = { text: 'Delete it?', confirm: 'Delete', cancel: 'Keep' };
const DIALOG = { width: 320, height: 160 };

/** The page of a module at its end of the port, and what the window around it does for it. */
class Page {
	port!: MessagePort;
	received: HostMessage[] = [];
	readonly showToast = vi.fn();
	readonly meterCanvas = new MeterCanvas();
	readonly dialogs = new PageDialogs('window-1', undefined);
	readonly frame = document.createElement('iframe');
	readonly connection: ModuleConnection;
	readonly #connected = new Set<() => void>();

	constructor(inDialog?: { settings: PageSettings } | { dialog: PageOfDialog }) {
		const store = {
			onConnect: (listener: () => void) => {
				this.#connected.add(listener);
				return () => this.#connected.delete(listener);
			}
		} as unknown as HostStore;
		const { showToast, meterCanvas, dialogs } = this;
		const host = {
			windowId: 'window-1',
			instanceId: 'com.alice.jingles',
			store,
			frame: () => this.frame
		};
		this.connection = new ModuleConnection(
			inDialog ? { ...host, ...inDialog } : { ...host, showToast, meterCanvas, dialogs }
		);
		this.open();
	}

	/** A new document, with a port and ids of its own. */
	open() {
		const { port1, port2 } = new MessageChannel();
		const received: HostMessage[] = [];
		port1.onmessage = ({ data }) => received.push(data);
		this.port = port1;
		this.received = received;
		this.connection.open(port2);
	}

	/** The webview lost touch with the store and subscribed again. */
	storeConnectsAgain() {
		this.#connected.forEach((listener) => listener());
	}

	async sends(...requests: PageRequest[]) {
		for (const request of requests) this.port.postMessage(JSON.stringify(request));
		await settled();
	}

	about(id: number) {
		return this.received.filter((message) => 'id' in message && message.id === id);
	}
}

/** Long enough for everything that was sent over the port to arrive. */
const settled = () => new Promise((resolve) => setTimeout(resolve, 20));

const rpc = (id: number, instanceId: string, command: string, payload = {}): PageRequest => ({
	id,
	kind: 'rpc',
	instanceId,
	interface: DECK,
	command,
	payload
});

describe('ModuleConnection', () => {
	let page: Page;

	beforeEach(async () => {
		mockConvertFileSrc('linux');
		for (const command of Object.values(commands)) command.mockReset().mockResolvedValue(null);
		page = new Page();
		await settled();
	});

	afterEach(() => {
		page.connection.close();
		document.documentElement.removeAttribute('style');
		overwriteGetLocale(() => 'en');
		clearMocks();
		vi.unstubAllGlobals();
	});

	it('tells the page which instance it is, and the theme and the language of the app', async () => {
		document.documentElement.style.setProperty('--color-primary-900', '#243741');
		overwriteGetLocale(() => 'nl');
		await settled();

		page.open();
		await settled();

		expect(page.received).toEqual([
			{
				kind: 'connected',
				instanceId: 'com.alice.jingles',
				language: 'nl',
				theme: { '--color-primary-900': '#243741' }
			}
		]);
	});

	it('tells the page the theme again when that changes, until it closes', async () => {
		const { style } = document.documentElement;
		page.received.length = 0;

		style.setProperty('--color-primary-900', 'white');
		await settled();
		const theme = { '--color-primary-900': 'white' };
		expect(page.received).toEqual([{ kind: 'themed', theme }]);

		page.connection.close();
		style.setProperty('--color-primary-900', 'black');
		await settled();
		expect(page.received).toHaveLength(1);
	});

	describe('in the settings dialog', () => {
		const save = vi.fn<PageSettings['save']>();
		const setUnsaved = vi.fn();
		const close = vi.fn();
		let dialogPage: Page;
		const saveSetting = (id: number, value: number): PageRequest => ({
			id,
			kind: 'saveSetting',
			key: 'fade',
			value
		});

		beforeEach(async () => {
			save.mockReset().mockResolvedValue(undefined);
			setUnsaved.mockReset();
			close.mockReset();
			dialogPage = new Page({
				settings: {
					values: { fade: 3 },
					save,
					setUnsaved,
					setMissing: vi.fn(),
					focusPage: vi.fn(),
					close
				}
			});
			await settled();
		});

		afterEach(() => dialogPage.connection.close());

		it('tells the page the values of its settings, which a window does not get', async () => {
			expect(dialogPage.received[0]).toMatchObject({ kind: 'connected', settings: { fade: 3 } });
			expect(page.received[0]).toMatchObject({ kind: 'connected' });
			expect(page.received[0]).not.toHaveProperty('settings.fade');

			dialogPage.connection.showSettings({ fade: 4 });
			await settled();
			expect(dialogPage.received[1]).toEqual({ kind: 'settingsChanged', values: { fade: 4 } });
		});

		it('saves one setting at a time, in order, and at most 16 wait', async () => {
			const answers: (() => void)[] = [];
			save.mockImplementation(() => new Promise<void>((resolve) => answers.push(resolve)));

			await dialogPage.sends(...Array.from({ length: 17 }, (_, id) => saveSetting(id, id)));

			expect(save.mock.calls).toEqual([['fade', 0]]);
			expect(dialogPage.about(16)).toEqual([{ kind: 'refused', id: 16, error: { kind: 'busy' } }]);
			answers[0]();
			await settled();
			expect(dialogPage.about(0)).toEqual([{ kind: 'answered', id: 0, value: null }]);
			expect(save.mock.calls).toEqual([
				['fade', 0],
				['fade', 1]
			]);
		});

		it('still saves what waits when the dialog closes, once', async () => {
			const answers: (() => void)[] = [];
			save.mockImplementation(() => new Promise<void>((resolve) => answers.push(resolve)));
			await dialogPage.sends(saveSetting(1, 1), saveSetting(2, 2), saveSetting(3, 3));
			expect(save.mock.calls).toEqual([['fade', 1]]);

			dialogPage.connection.close();
			dialogPage.connection.close();

			const all = [
				['fade', 1],
				['fade', 2],
				['fade', 3]
			];
			expect(save.mock.calls).toEqual(all);
			answers.forEach((answer) => answer());
			await settled();
			expect(save.mock.calls).toEqual(all);
		});

		it('leaves a save that fails after the dialog closed to the dialog', async () => {
			save.mockRejectedValue(new Error('the disk is full'));
			await dialogPage.sends(saveSetting(1, 1), saveSetting(2, 2));

			dialogPage.connection.close();
			await settled();

			expect(save).toHaveBeenCalledTimes(2);
		});

		it('still saves what waits when the page opens again, and 16 wait at most', async () => {
			const answers: (() => void)[] = [];
			save.mockImplementation(() => new Promise<void>((resolve) => answers.push(resolve)));
			await dialogPage.sends(...Array.from({ length: 16 }, (_, id) => saveSetting(id, id)));

			dialogPage.open();
			await dialogPage.sends(saveSetting(50, 50));

			expect(dialogPage.about(50)).toEqual([{ kind: 'refused', id: 50, error: { kind: 'busy' } }]);
			answers[0]();
			await settled();
			expect(save.mock.calls).toEqual([
				['fade', 0],
				['fade', 1]
			]);
		});

		it('refuses a save without an answer 5 seconds after the page of the app subscribed again', async () => {
			vi.useFakeTimers({ shouldAdvanceTime: true, toFake: ['setTimeout', 'clearTimeout'] });
			save.mockImplementationOnce(() => new Promise<void>(() => {}));
			await dialogPage.sends(saveSetting(1, 1), saveSetting(2, 2));

			dialogPage.storeConnectsAgain();
			await vi.advanceTimersByTimeAsync(5000);
			await settled();
			vi.useRealTimers();

			const error = { kind: 'failed', reason: expect.any(String) };
			expect(dialogPage.about(1)).toEqual([{ kind: 'refused', id: 1, error }]);
			expect(dialogPage.about(2)).toEqual([{ kind: 'answered', id: 2, value: null }]);
		});

		it('says why a setting is not saved', async () => {
			const wrong = { kind: 'wrongPayload', problem: 'too much' };
			save.mockRejectedValueOnce(wrong).mockRejectedValueOnce(new Error('the disk is full'));

			await dialogPage.sends(saveSetting(1, 500), saveSetting(2, 5));

			expect(dialogPage.about(1)).toEqual([{ kind: 'refused', id: 1, error: wrong }]);
			expect(dialogPage.about(2)).toEqual([
				{ kind: 'refused', id: 2, error: { kind: 'failed', reason: 'the disk is full' } }
			]);
		});

		it('has commands and state, and refuses what is for a window', async () => {
			const refused: PageRequest[] = [
				{ id: 1, kind: 'showToast', toast: { kind: 'info', text: 'Hi' } },
				{ id: 2, kind: 'coverArt', songId: 'song', size: 64 },
				{ id: 3, kind: 'takeSongs' },
				{ id: 4, kind: 'pressSongs' },
				{ id: 5, kind: 'showMeter', source: { instance: 'deck-a', interface: DECK } },
				{ id: 6, kind: 'ask', question: QUESTION },
				{ id: 7, kind: 'openDialog', dialog: DIALOG },
				{ id: 8, kind: 'closeDialog' },
				{ id: 10, kind: 'nameWindow', name: { text: 'Main' } }
			];

			await dialogPage.sends(rpc(9, 'deck-a', 'play'), ...refused);

			expect(dialogPage.about(9)).toEqual([{ kind: 'answered', id: 9, value: null }]);
			for (const { id } of refused) {
				expect(dialogPage.about(id)).toEqual([
					{ kind: 'refused', id, error: { kind: 'unsupported' } }
				]);
			}
			expect(dialogPage.showToast).not.toHaveBeenCalled();
		});

		it('refuses a window the settings', async () => {
			await page.sends(
				saveSetting(1, 5),
				{ id: 2, kind: 'setUnsaved', unsaved: true },
				{ id: 3, kind: 'escape' },
				{ id: 4, kind: 'closeDialog' }
			);

			for (const id of [1, 2, 3, 4]) {
				expect(page.about(id)).toEqual([{ kind: 'refused', id, error: { kind: 'unsupported' } }]);
			}
			expect(save).not.toHaveBeenCalled();
		});

		it('closes the dialog on Escape, with what was said before it', async () => {
			const told: string[] = [];
			setUnsaved.mockImplementation((unsaved) => told.push(unsaved ? 'unsaved' : 'saved'));
			close.mockImplementation(() => told.push('close'));

			await dialogPage.sends(
				{ id: 1, kind: 'setUnsaved', unsaved: true },
				{ id: 2, kind: 'escape' }
			);

			expect(told).toEqual(['unsaved', 'close']);
		});

		it('forgets what was unsaved when the page opens again', async () => {
			await dialogPage.sends({ id: 1, kind: 'setUnsaved', unsaved: true });
			expect(setUnsaved).toHaveBeenLastCalledWith(true);

			dialogPage.open();

			expect(setUnsaved).toHaveBeenLastCalledWith(false);
		});
	});

	describe('in a dialog that the module opened', () => {
		const told: unknown[] = [];
		let dialogPage: Page;

		beforeEach(async () => {
			told.length = 0;
			dialogPage = new Page({
				dialog: {
					title: 'Rename',
					value: { name: 'Intro' },
					setUnsaved: (unsaved) => told.push(unsaved ? 'unsaved' : 'saved'),
					setMissing: vi.fn(),
					focusPage: vi.fn(),
					close: () => told.push('close'),
					answer: (value) => told.push({ answer: value })
				}
			});
			await settled();
			told.length = 0;
		});

		afterEach(() => dialogPage.connection.close());

		it('gives the page what the window gave along', () => {
			expect(dialogPage.received[0]).toMatchObject({ dialog: { value: { name: 'Intro' } } });
			expect(dialogPage.received[0]).not.toHaveProperty('settings.fade');
			expect(page.received[0]).not.toHaveProperty('dialog.value');
		});

		it('takes its answer, and Escape with what is unsaved', async () => {
			await dialogPage.sends(
				{ id: 1, kind: 'setUnsaved', unsaved: true },
				{ id: 2, kind: 'escape' },
				{ id: 3, kind: 'closeDialog', answer: { name: 'Outro' } }
			);

			expect(told).toEqual(['unsaved', 'close', { answer: { name: 'Outro' } }]);
		});

		it('has commands and state, and refuses what is for a window or for the settings', async () => {
			const refused: PageRequest[] = [
				{ id: 1, kind: 'showToast', toast: { kind: 'info', text: 'Hi' } },
				{ id: 2, kind: 'takeSongs' },
				{ id: 3, kind: 'saveSetting', key: 'fade', value: 3 },
				{ id: 4, kind: 'ask', question: QUESTION },
				{ id: 5, kind: 'openDialog', dialog: DIALOG }
			];

			await dialogPage.sends(rpc(9, 'deck-a', 'play'), ...refused);

			expect(dialogPage.about(9)).toEqual([{ kind: 'answered', id: 9, value: null }]);
			for (const { id } of refused) {
				expect(dialogPage.about(id)).toEqual([
					{ kind: 'refused', id, error: { kind: 'unsupported' } }
				]);
			}
		});
	});

	describe('dialogs', () => {
		it('open for the page of a window, which gets the answer', async () => {
			await page.sends({ id: 1, kind: 'ask', question: QUESTION });
			page.dialogs.current!.answer(true);
			await settled();
			await page.sends({ id: 2, kind: 'openDialog', dialog: DIALOG });
			page.dialogs.current!.answer({ name: 'Outro' });
			await settled();

			expect(page.about(1)).toEqual([{ kind: 'answered', id: 1, value: true }]);
			expect(page.about(2)).toEqual([{ kind: 'answered', id: 2, value: { name: 'Outro' } }]);
		});

		it.each([
			['opens again', () => page.open()],
			['is gone', () => page.connection.close()]
		])('go when that page %s', async (_what, end) => {
			await page.sends({ id: 1, kind: 'openDialog', dialog: DIALOG });
			expect(page.dialogs.current).toBeDefined();

			end();

			expect(page.dialogs.current).toBeUndefined();
		});
	});

	describe('commands', () => {
		/** The commands that the host got and did not answer yet. */
		let inHost: {
			sent: string;
			answer: (value: unknown) => void;
			refuse: (err: unknown) => void;
		}[];

		beforeEach(() => {
			inHost = [];
			commands.moduleRpc.mockImplementation(
				(windowId, target, _interface, command) =>
					new Promise((answer, refuse) => {
						inHost.push({ sent: `${windowId}: ${target} ${command}`, answer, refuse });
					})
			);
		});

		const sent = () => inHost.map((command) => command.sent);

		it('go out for the window that the page is in, and the answer comes back', async () => {
			const claims = { ...rpc(1, 'deck-a', 'seek', { seconds: 3 }), windowId: 'window-2' };
			await page.sends(claims);

			expect(commands.moduleRpc).toHaveBeenCalledExactlyOnceWith(
				'window-1',
				'deck-a',
				DECK,
				'seek',
				{ seconds: 3 }
			);
			inHost[0].answer({ at: 3 });
			await settled();
			expect(page.about(1)).toEqual([{ kind: 'answered', id: 1, value: { at: 3 } }]);
		});

		it('go to one instance one at a time, in order, and do not wait for another instance', async () => {
			await page.sends(
				rpc(1, 'deck-a', 'load'),
				rpc(2, 'deck-a', 'play'),
				rpc(3, 'deck-b', 'stop'),
				rpc(4, 'deck-a', 'seek')
			);
			expect(sent()).toEqual(['window-1: deck-a load', 'window-1: deck-b stop']);

			inHost[0].refuse({ kind: 'failed', reason: 'playing' });
			await settled();
			expect(sent().slice(2)).toEqual(['window-1: deck-a play']);
			inHost[2].answer(null);
			await settled();
			expect(sent().slice(3)).toEqual(['window-1: deck-a seek']);

			expect(page.about(1)).toEqual([
				{ kind: 'refused', id: 1, error: { kind: 'failed', reason: 'playing' } }
			]);
			expect(page.about(2)).toEqual([{ kind: 'answered', id: 2, value: null }]);
		});

		it('say what is wrong with one that Tauri can not read', async () => {
			await page.sends(rpc(1, 'deck-a', 'load'));
			inHost[0].refuse('recursion limit exceeded');
			await settled();

			const error = { kind: 'wrongPayload', problem: 'recursion limit exceeded' };
			expect(page.about(1)).toEqual([{ kind: 'refused', id: 1, error }]);
		});

		it('are 16 at most, also when the module opens its page again', async () => {
			const many = (from: number) =>
				Array.from({ length: 17 }, (_, i) => rpc(from + i, `deck-${from + i}`, 'play'));
			await page.sends(...many(1));
			expect(inHost).toHaveLength(16);
			expect(page.about(17)).toEqual([{ kind: 'refused', id: 17, error: { kind: 'busy' } }]);

			page.open();
			await page.sends(...many(1));
			expect(inHost).toHaveLength(16);
			expect(page.about(1)).toEqual([{ kind: 'refused', id: 1, error: { kind: 'busy' } }]);

			inHost[0].answer('for the page before');
			await settled();
			expect(page.about(1)).toHaveLength(1);
			await page.sends(rpc(20, 'deck-a', 'play'));
			expect(inHost).toHaveLength(17);
		});

		it('that wait are not sent once the module is gone', async () => {
			await page.sends(rpc(1, 'deck-a', 'load'), rpc(2, 'deck-a', 'play'));

			page.connection.close();
			inHost[0].answer(null);
			await page.sends(rpc(3, 'deck-a', 'stop'));

			expect(sent()).toEqual(['window-1: deck-a load']);
		});

		describe('when the page of the app subscribed again, as answers can have got lost', () => {
			const lost = (id: number) => [
				{ kind: 'refused', id, error: { kind: 'failed', reason: expect.any(String) } }
			];
			const waits = async (ms: number) => {
				await vi.advanceTimersByTimeAsync(ms);
				await settled();
			};

			beforeEach(() => {
				vi.useFakeTimers({ shouldAdvanceTime: true, toFake: ['setTimeout', 'clearTimeout'] });
			});

			afterEach(() => {
				vi.useRealTimers();
			});

			it('still give the answer of one that was only slow, and the next one waits for it', async () => {
				await page.sends(rpc(1, 'deck-a', 'load'), rpc(2, 'deck-a', 'play'));

				page.storeConnectsAgain();
				await waits(4000);
				expect(page.about(1)).toEqual([]);
				expect(sent()).toEqual(['window-1: deck-a load']);
				inHost[0].answer('done');
				await settled();
				expect(sent().slice(1)).toEqual(['window-1: deck-a play']);
				await waits(5000);

				expect(page.about(1)).toEqual([{ kind: 'answered', id: 1, value: 'done' }]);
				expect(page.about(2)).toEqual([]);
			});

			it('leave no timer behind when none of them waits', () => {
				page.storeConnectsAgain();

				expect(vi.getTimerCount()).toBe(0);
			});

			it('that have no answer after 5 seconds are refused, and never sent twice, and the next ones go out', async () => {
				await page.sends(
					rpc(1, 'deck-a', 'load'),
					rpc(2, 'deck-a', 'play'),
					rpc(3, 'deck-b', 'stop')
				);

				page.storeConnectsAgain();
				await waits(5000);

				expect(page.about(1)).toEqual(lost(1));
				expect(page.about(2)).toEqual([]);
				expect(page.about(3)).toEqual(lost(3));
				expect(sent()).toEqual([
					'window-1: deck-a load',
					'window-1: deck-b stop',
					'window-1: deck-a play'
				]);
				inHost[2].answer(null);
				await settled();
				expect(page.about(2)).toEqual([{ kind: 'answered', id: 2, value: null }]);
			});

			it('ignore an answer that comes after that', async () => {
				await page.sends(
					rpc(1, 'deck-a', 'load'),
					rpc(2, 'deck-a', 'play'),
					rpc(3, 'deck-a', 'seek')
				);
				page.storeConnectsAgain();
				await waits(5000);

				inHost[0].answer('late');
				await settled();

				expect(page.about(1)).toEqual(lost(1));
				expect(sent()).toEqual(['window-1: deck-a load', 'window-1: deck-a play']);
			});

			it('have room for 16 again after that', async () => {
				const many = Array.from({ length: 16 }, (_, i) => rpc(i + 1, `deck-${i}`, 'play'));
				await page.sends(...many);

				page.storeConnectsAgain();
				await waits(5000);
				await page.sends(rpc(17, 'deck-0', 'stop'));

				expect(page.about(17)).toEqual([]);
				expect(sent().slice(16)).toEqual(['window-1: deck-0 stop']);
			});
		});
	});

	describe('state', () => {
		const subscribe = (id: number): PageRequest => ({ id, kind: 'subscribe', interfaces: [DECK] });
		const snapshot = (seq: number): StoreMessage => ({
			kind: 'snapshot',
			epoch: 1,
			seq,
			entries: []
		});
		const patch = (seq: number): StoreMessage => ({
			kind: 'patch',
			epoch: 1,
			seq,
			instance: 'deck-a',
			interface: DECK,
			changes: { isPlaying: true }
		});

		/** What the host sends over the channel of a subscription, by the order in which they came. */
		function hostSends(subscription: number, ...messages: StoreMessage[]) {
			const channel = commands.moduleSubscribe.mock.calls[subscription][3];
			const update: StoreUpdate = { messages, live: [] };
			channel.onmessage(update);
			return update;
		}
		const numberOf = (subscription: number) =>
			commands.moduleSubscribe.mock.calls[subscription][1] as number;

		it('comes to the page, which asks for each next update once', async () => {
			await page.sends(subscribe(1));
			expect(commands.moduleSubscribe).toHaveBeenCalledExactlyOnceWith(
				'window-1',
				expect.any(Number),
				[DECK],
				expect.any(FakeChannel)
			);

			const first = hostSends(0, snapshot(4));
			await page.sends({ id: 1, kind: 'acknowledge' }, { id: 1, kind: 'acknowledge' });
			expect(commands.moduleAck).toHaveBeenCalledExactlyOnceWith(numberOf(0));
			const second = hostSends(0, patch(5), patch(6));
			await settled();

			expect(page.about(1)).toEqual([
				{ kind: 'updated', id: 1, update: first },
				{ kind: 'updated', id: 1, update: second }
			]);
		});

		it('starts over after a gap, and the page sees a snapshot instead', async () => {
			await page.sends(subscribe(1));
			hostSends(0, snapshot(4));

			hostSends(0, patch(6));
			await settled();
			expect(commands.moduleSubscribe).toHaveBeenCalledTimes(2);
			expect(numberOf(1)).toBe(numberOf(0));
			hostSends(0, patch(5));
			const update = hostSends(1, snapshot(9));
			await settled();

			expect(page.about(1).slice(1)).toEqual([{ kind: 'updated', id: 1, update }]);
		});

		it('starts over when the page of the app subscribed again', async () => {
			await page.sends(subscribe(1), subscribe(2), { id: 2, kind: 'unsubscribe' });

			page.storeConnectsAgain();
			await settled();

			expect(commands.moduleSubscribe).toHaveBeenCalledTimes(3);
			const update = hostSends(2, snapshot(9));
			await settled();
			expect(page.about(1)).toEqual([{ kind: 'updated', id: 1, update }]);
		});

		it('starts over then as well when an answer of the host got lost', async () => {
			let refuseLate: (err: unknown) => void = () => {};
			commands.moduleSubscribe.mockReturnValueOnce(
				new Promise((_resolve, reject) => (refuseLate = reject))
			);
			await page.sends(subscribe(1));

			page.storeConnectsAgain();
			await settled();
			expect(commands.moduleSubscribe).toHaveBeenCalledTimes(2);
			// The host takes a call under an old number for another subscription, if it comes last.
			expect(numberOf(1)).not.toBe(numberOf(0));

			refuseLate({ kind: 'unavailable' });
			hostSends(0, snapshot(3));
			const update = hostSends(1, snapshot(9));
			await page.sends({ id: 1, kind: 'acknowledge' });
			expect(page.about(1)).toEqual([{ kind: 'updated', id: 1, update }]);
			expect(commands.moduleAck).toHaveBeenCalledExactlyOnceWith(numberOf(1));

			await page.sends({ id: 1, kind: 'unsubscribe' });
			expect(commands.moduleUnsubscribe).toHaveBeenLastCalledWith(numberOf(1));
		});

		it('leaves none behind when the host only started it after the page of the app subscribed again', async () => {
			let hostStartsIt: () => void = () => {};
			commands.moduleSubscribe.mockReturnValueOnce(
				new Promise<void>((resolve) => (hostStartsIt = resolve))
			);
			await page.sends(subscribe(1));

			page.storeConnectsAgain();
			await settled();
			expect(commands.moduleUnsubscribe).not.toHaveBeenCalled();
			hostStartsIt();
			await settled();
			expect(commands.moduleUnsubscribe).toHaveBeenCalledExactlyOnceWith(numberOf(0));

			page.storeConnectsAgain();
			await settled();
			expect(commands.moduleUnsubscribe).toHaveBeenLastCalledWith(numberOf(1));
			expect(commands.moduleSubscribe).toHaveBeenCalledTimes(3);
		});

		it('ends when the page says so, and when the module is gone', async () => {
			await page.sends(subscribe(1), subscribe(2));
			expect(numberOf(1)).not.toBe(numberOf(0));

			await page.sends({ id: 1, kind: 'unsubscribe' });
			expect(commands.moduleUnsubscribe).toHaveBeenCalledExactlyOnceWith(numberOf(0));
			hostSends(0, snapshot(1));
			await settled();
			expect(page.about(1)).toEqual([]);

			page.connection.close();
			await settled();
			expect(commands.moduleUnsubscribe).toHaveBeenLastCalledWith(numberOf(1));
		});

		it('says why the host refuses it', async () => {
			commands.moduleSubscribe.mockRejectedValue({ kind: 'denied' });
			await page.sends(subscribe(1));

			expect(page.about(1)).toEqual([{ kind: 'refused', id: 1, error: { kind: 'denied' } }]);
		});

		it('has 16 subscriptions at most, with those that the host is not done with', async () => {
			let hostIsDone = () => {};
			commands.moduleUnsubscribe.mockReturnValue(
				new Promise<void>((resolve) => (hostIsDone = resolve))
			);
			const ids = Array.from({ length: 16 }, (_, i) => i + 1);
			await page.sends(...ids.map(subscribe));
			const busy = (id: number) => [{ kind: 'refused', id, error: { kind: 'busy' } }];

			await page.sends(subscribe(17), { id: 1, kind: 'unsubscribe' }, subscribe(18));
			expect(page.about(17)).toEqual(busy(17));
			expect(page.about(18)).toEqual(busy(18));
			page.open();
			await page.sends(subscribe(1));
			expect(page.about(1)).toEqual(busy(1));

			hostIsDone();
			await settled();
			await page.sends(subscribe(2));
			expect(page.about(2)).toEqual([]);
			expect(commands.moduleSubscribe).toHaveBeenCalledTimes(17);
		});

		it('has room for 16 again when the page of the app subscribed again', async () => {
			const answers: (() => void)[] = [];
			commands.moduleUnsubscribe.mockImplementation(
				() => new Promise<void>((resolve) => answers.push(resolve))
			);
			const ids = Array.from({ length: 16 }, (_, i) => i + 1);
			await page.sends(...ids.map(subscribe));
			await page.sends(...ids.map((id): PageRequest => ({ id, kind: 'unsubscribe' })));

			page.storeConnectsAgain();
			await page.sends(...ids.map((id) => subscribe(id + 20)));
			expect(page.about(36)).toEqual([]);

			answers.forEach((answer) => answer());
			await page.sends(subscribe(40));
			expect(page.about(40)).toEqual([{ kind: 'refused', id: 40, error: { kind: 'busy' } }]);
		});
	});

	describe('meters', () => {
		const showMeter = (id: number, instance = 'deck-a', name = DECK): PageRequest => ({
			id,
			kind: 'showMeter',
			source: { instance, interface: name }
		});
		const level = (loudness: number) => ({
			peak: [loudness, loudness],
			rms: [loudness, loudness]
		});
		const refused = (id: number, kind: string) => [{ kind: 'refused', id, error: { kind } }];
		const place = { box: { x: 1, y: 2, width: 12, height: 80 }, shown: null };

		/** What the host sends over the channel of the last subscription. */
		function hostSends(update: Partial<StoreUpdate>) {
			const channel = commands.moduleSubscribe.mock.lastCall![3];
			channel.onmessage({ messages: [], live: [], ...update });
		}
		const snapshot = (levels: Record<string, unknown>): StoreMessage => ({
			kind: 'snapshot',
			epoch: 1,
			seq: 1,
			entries: Object.entries(levels).map(([instance, shown]) => ({
				instance,
				interface: DECK,
				state: { level: shown }
			}))
		});

		let add: MockInstance<MeterCanvas['add']>;
		let drawLevels: MockInstance<MeterCanvas['drawLevels']>;
		const takeOff = vi.fn();
		const meters = () => add.mock.calls.map(([meter]) => meter);

		beforeEach(() => {
			takeOff.mockClear();
			add = vi.spyOn(page.meterCanvas, 'add').mockReturnValue(takeOff);
			drawLevels = vi.spyOn(page.meterCanvas, 'drawLevels');
		});

		it('go on the canvas once the host lets the module read the level', async () => {
			await page.sends(showMeter(1), showMeter(2, 'deck-b'), { id: 1, kind: 'moveMeter', place });
			expect(commands.moduleSubscribe).toHaveBeenCalledExactlyOnceWith(
				'window-1',
				expect.any(Number),
				[DECK],
				expect.any(FakeChannel)
			);
			expect(add).not.toHaveBeenCalled();

			hostSends({ messages: [snapshot({ 'deck-a': level(0.5) })] });

			expect(meters()).toEqual([
				{ frame: page.frame, place, level: level(0.5) },
				expect.objectContaining({ level: level(0) })
			]);
			expect(commands.moduleAck).toHaveBeenCalledOnce();
			expect(page.about(1)).toEqual([]);
		});

		it('follow the levels, and show silence for an instance that is gone', async () => {
			await page.sends(showMeter(1));
			hostSends({ messages: [snapshot({ 'deck-a': level(0.5) })] });
			const [meter] = meters();
			drawLevels.mockClear();

			hostSends({
				live: [{ instance: 'deck-a', interface: DECK, field: 'level', value: level(0.75) }]
			});
			expect(meter.level).toEqual(level(0.75));
			expect(drawLevels).toHaveBeenCalledOnce();

			hostSends({
				messages: [{ kind: 'removed', epoch: 1, seq: 2, instance: 'deck-a', interface: DECK }]
			});
			expect(meter.level).toEqual(level(0));
			expect(add).toHaveBeenCalledOnce();
		});

		it('move with their place in the page', async () => {
			await page.sends(showMeter(1));
			hostSends({ messages: [snapshot({})] });
			const moveMeters = vi.spyOn(page.meterCanvas, 'moveMeters');

			await page.sends({ id: 1, kind: 'moveMeter', place }, { id: 9, kind: 'moveMeter', place });

			expect(meters()[0].place).toEqual(place);
			expect(moveMeters).toHaveBeenCalledOnce();
		});

		it('are refused when the module may not read the interface', async () => {
			commands.moduleSubscribe.mockRejectedValue({ kind: 'denied' });

			await page.sends(showMeter(1), showMeter(2));

			expect(page.about(1)).toEqual(refused(1, 'denied'));
			expect(page.about(2)).toEqual(refused(2, 'denied'));
			expect(add).not.toHaveBeenCalled();
		});

		it('are 32 at most', async () => {
			await page.sends(...Array.from({ length: 33 }, (_, i) => showMeter(i + 1)));
			expect(page.about(32)).toEqual([]);
			expect(page.about(33)).toEqual(refused(33, 'busy'));

			await page.sends({ id: 1, kind: 'hideMeter' }, showMeter(34));
			expect(page.about(34)).toEqual([]);
		});

		it('leave the levels alone after the last one, and go with the module', async () => {
			await page.sends(showMeter(1), showMeter(2), showMeter(3, 'mic', 'com.alice:mic@1'));
			hostSends({ messages: [snapshot({})] });

			await page.sends({ id: 1, kind: 'hideMeter' });
			expect(commands.moduleUnsubscribe).not.toHaveBeenCalled();
			await page.sends({ id: 2, kind: 'hideMeter' }, { id: 2, kind: 'hideMeter' });
			expect(commands.moduleUnsubscribe).toHaveBeenCalledOnce();
			expect(takeOff).not.toHaveBeenCalled();

			page.connection.close();
			await settled();
			expect(takeOff).toHaveBeenCalledOnce();
			expect(commands.moduleUnsubscribe).toHaveBeenCalledTimes(2);
		});
	});

	describe('messages', () => {
		/** The texts of the messages that were closed. */
		let closed: string[];

		beforeEach(() => {
			closed = [];
			page.showToast.mockImplementation(
				({ text }) =>
					() =>
						closed.push(text)
			);
		});

		const showToast = (id: number, text: string, lasting?: boolean): PageRequest => ({
			id,
			kind: 'showToast',
			toast: { kind: 'info', text, lasting }
		});

		it('show in the window, no longer than 1000 characters, until the page closes them', async () => {
			await page.sends(showToast(1, 'x'.repeat(1001)));
			expect(page.showToast).toHaveBeenCalledExactlyOnceWith({
				kind: 'info',
				text: 'x'.repeat(1000),
				lasting: false
			});

			await page.sends({ id: 1, kind: 'closeToast' }, { id: 1, kind: 'closeToast' });
			expect(closed).toHaveLength(1);
		});

		it('are 20 at most: the oldest goes, and one that lasts goes last', async () => {
			await page.sends(showToast(0, 'lasts', true));
			for (let id = 1; id <= 21; id++) await page.sends(showToast(id, `${id}`));
			expect(closed).toEqual(['1', '2']);

			for (let id = 30; id < 50; id++) await page.sends(showToast(id, `lasts ${id}`, true));
			expect(closed.slice(2)).toEqual([
				...Array.from({ length: 19 }, (_, i) => `${i + 3}`),
				'lasts'
			]);
		});

		it('go with the page that showed them', async () => {
			await page.sends(showToast(1, 'a'), showToast(2, 'b', true));

			page.open();

			expect(closed).toEqual(['a', 'b']);
		});
	});

	describe('covers', () => {
		const coverArt = (id: number, songId: string): PageRequest => ({
			id,
			kind: 'coverArt',
			songId,
			size: 64
		});

		it('come from the host as bytes, one at a time', async () => {
			const bytes = new Uint8Array([1, 2, 3]);
			const answers: ((response: Response) => void)[] = [];
			const fetched = vi.fn(() => new Promise<Response>((resolve) => answers.push(resolve)));
			vi.stubGlobal('fetch', fetched);
			await page.sends(coverArt(1, 'a/../b?c'), coverArt(2, 'none'), coverArt(3, 'broken'));

			expect(fetched.mock.calls).toEqual([
				['streamline-media://localhost/art/a%2F..%2Fb%3Fc?size=64']
			]);
			for (const [i, response] of [
				new Response(bytes),
				new Response(null, { status: 404 }),
				new Response(null, { status: 400 })
			].entries()) {
				answers[i](response);
				await settled();
			}

			expect(page.received.slice(1)).toEqual([
				{ kind: 'answered', id: 1, value: expect.anything() },
				{ kind: 'answered', id: 2, value: null },
				{
					kind: 'refused',
					id: 3,
					error: { kind: 'failed', reason: "the cover can't be read (400)" }
				}
			]);
			const [, { value }] = page.received as { value: ArrayBuffer }[];
			expect([...new Uint8Array(value)]).toEqual([1, 2, 3]);
		});

		it('come again when the page of the app subscribed again, as one can have got lost', async () => {
			const fetched = vi.fn(() => new Promise<Response>(() => {}));
			vi.stubGlobal('fetch', fetched);
			await page.sends(coverArt(1, 'a'), coverArt(2, 'b'));
			fetched.mockResolvedValue(new Response(null, { status: 404 }));

			page.storeConnectsAgain();
			await settled();

			const lost = { kind: 'failed', reason: expect.any(String) };
			expect(page.about(1)).toEqual([{ kind: 'refused', id: 1, error: lost }]);
			expect(page.about(2)).toEqual([{ kind: 'answered', id: 2, value: null }]);
		});

		it('are 200 at most that wait', async () => {
			vi.stubGlobal('fetch', () => new Promise(() => {}));

			await page.sends(...Array.from({ length: 201 }, (_, i) => coverArt(i, 'song')));

			expect(page.received.slice(1)).toEqual([
				{ kind: 'refused', id: 200, error: { kind: 'busy' } }
			]);
		});
	});

	describe('the names of its window', () => {
		const named = (id: number, text: string): PageRequest => ({
			id,
			kind: 'nameWindow',
			name: { text }
		});

		it('go to the host one at a time, and the page hears what came of each', async () => {
			commands.moduleNameWindow
				.mockResolvedValueOnce('Main')
				.mockRejectedValueOnce({ kind: 'busy' })
				.mockResolvedValueOnce(null);

			await page.sends(named(1, 'Main'), named(2, 'Other'), {
				id: 3,
				kind: 'nameWindow',
				name: { firstFreeOf: ['A'] }
			});

			expect(commands.moduleNameWindow.mock.calls).toEqual([
				['window-1', { text: 'Main' }],
				['window-1', { text: 'Other' }],
				['window-1', { firstFreeOf: ['A'] }]
			]);
			expect(page.about(1)).toEqual([{ kind: 'answered', id: 1, value: 'Main' }]);
			expect(page.about(2)).toEqual([{ kind: 'refused', id: 2, error: { kind: 'busy' } }]);
			expect(page.about(3)).toEqual([{ kind: 'answered', id: 3, value: null }]);
		});

		it('are the last one of each while the host is at work, and only a first free one waits with 16', async () => {
			let answer: (name: string) => void = () => {};
			commands.moduleNameWindow.mockReturnValueOnce(
				new Promise<string>((resolve) => (answer = resolve))
			);
			const pick = (id: number): PageRequest => ({
				id,
				kind: 'nameWindow',
				name: { firstFreeOf: ['A'] }
			});

			await page.sends(...Array.from({ length: 30 }, (_, id) => named(id, `${id}`)));
			expect(commands.moduleNameWindow).toHaveBeenCalledOnce();
			expect(page.about(1)).toEqual([{ kind: 'answered', id: 1, value: null }]);
			expect(page.about(29)).toEqual([]);
			await page.sends(...Array.from({ length: 17 }, (_, id) => pick(30 + id)), named(47, 'Last'));
			expect(page.about(45)).toEqual([{ kind: 'refused', id: 45, error: { kind: 'busy' } }]);

			commands.moduleNameWindow.mockImplementation(async (_windowId, name) =>
				'text' in name ? name.text : 'A'
			);
			answer('0');
			await settled();

			const names = commands.moduleNameWindow.mock.calls.map(([, name]) => name);
			expect(names.slice(0, 3)).toEqual([{ text: '0' }, { text: '29' }, { firstFreeOf: ['A'] }]);
			expect(names.at(-1)).toEqual({ text: 'Last' });
			expect(page.about(0)).toEqual([{ kind: 'answered', id: 0, value: '0' }]);
			expect(page.about(47)).toEqual([{ kind: 'answered', id: 47, value: 'Last' }]);
		});

		it('do not come from a page that is gone', async () => {
			let answer = () => {};
			commands.moduleNameWindow.mockReturnValueOnce(
				new Promise<void>((resolve) => (answer = resolve))
			);
			await page.sends(named(1, 'Old'), named(2, 'Older'));

			page.open();
			answer();
			await page.sends(named(1, 'New'));

			expect(commands.moduleNameWindow.mock.calls).toEqual([
				['window-1', { text: 'Old' }],
				['window-1', { text: 'New' }]
			]);
		});
	});

	describe('the frame of the engine', () => {
		const reads = (...ids: number[]) => ids.map((id): PageRequest => ({ id, kind: 'engineNow' }));

		it('comes from the host each time, or the reason why there is none', async () => {
			commands.moduleEngineNow
				.mockResolvedValueOnce(256)
				.mockRejectedValueOnce({ kind: 'unavailable' });

			await page.sends(...reads(1, 2));

			expect(page.about(1)).toEqual([{ kind: 'answered', id: 1, value: 256 }]);
			expect(page.about(2)).toEqual([{ kind: 'refused', id: 2, error: { kind: 'unavailable' } }]);
		});

		it('is for the page of a dialog and of the settings as well', async () => {
			commands.moduleEngineNow.mockResolvedValue(256);
			const settings = { values: {}, save: vi.fn(), setUnsaved: vi.fn(), close: vi.fn() };
			const dialog = { value: 1, answer: vi.fn(), setUnsaved: vi.fn(), close: vi.fn() };
			for (const place of [{ settings }, { dialog }]) {
				const inDialog = new Page(place as unknown as ConstructorParameters<typeof Page>[0]);

				await inDialog.sends(...reads(1));

				expect(inDialog.about(1)).toEqual([{ kind: 'answered', id: 1, value: 256 }]);
				inDialog.connection.close();
			}
		});

		it('is asked for 16 times at once, and then the page is busy', async () => {
			commands.moduleEngineNow.mockReturnValue(new Promise(() => {}));

			await page.sends(...reads(...Array.from({ length: 17 }, (_, id) => id)));

			expect(page.about(15)).toEqual([]);
			expect(page.about(16)).toEqual([{ kind: 'refused', id: 16, error: { kind: 'busy' } }]);
		});

		it('is refused when the answer got lost, and the next one comes', async () => {
			commands.moduleEngineNow
				.mockReturnValueOnce(new Promise(() => {}))
				.mockResolvedValueOnce(512);
			await page.sends(...reads(1, 2));

			page.storeConnectsAgain();
			await settled();

			expect(page.about(1)).toMatchObject([{ kind: 'refused', error: { kind: 'failed' } }]);
			expect(page.about(2)).toEqual([{ kind: 'answered', id: 2, value: 512 }]);
		});
	});

	it('ignores what is not a request', async () => {
		for (const nonsense of ['{', '{"id":1}', 7, null, { ...rpc(1, 'deck-a', 'play') }]) {
			page.port.postMessage(nonsense);
		}
		await settled();

		expect(commands.moduleRpc).not.toHaveBeenCalled();
		expect(page.received).toHaveLength(1);
	});
});
