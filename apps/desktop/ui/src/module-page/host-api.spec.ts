import type { DialogHostApi, HostApi, SettingsHostApi, StateMessage } from '@streamline/components';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { StoreUpdate } from '../lib/bindings';
import { connectHostApi } from './host-api';
import type { HostMessage, PageRequest } from './port-messages';

const DECK = 'streamline:deck@1';

/** The end of the port that the window around the page has. */
let host: MessagePort;
let requests: PageRequest[];
let hostApi: HostApi;

/** Those of a module without Dutch. */
const loadTexts = vi.fn(async () => ({ text: (key: string) => `the ${key}`, language: 'en' }));

const tell = (message: HostMessage) => host.postMessage(message);

/** The requests so far, once there are this many. */
async function asked(count: number): Promise<PageRequest[]> {
	await vi.waitFor(() => expect(requests).toHaveLength(count));
	return requests;
}

/** Long enough for everything that was sent over the port to arrive. */
const settled = () => new Promise((resolve) => setTimeout(resolve, 20));

describe('hostApi in the page of a module', () => {
	beforeEach(async () => {
		const { port1, port2 } = new MessageChannel();
		host = port1;
		requests = [];
		host.onmessage = ({ data }) => requests.push(JSON.parse(data));
		const connected = connectHostApi(port2, loadTexts);
		const theme = { '--color-primary-900': '#243741', '--color-primary-100': '#e1ebef' };
		tell({ kind: 'connected', instanceId: 'jingles-1', language: 'nl', theme });
		hostApi = await connected;
	});

	afterEach(() => {
		host.close();
		document.documentElement.removeAttribute('style');
		document.documentElement.removeAttribute('lang');
		vi.clearAllMocks();
		vi.restoreAllMocks();
	});

	it('follows the songs that are dragged over the window, for as long as somebody listens', async () => {
		const [first, second] = [vi.fn(), vi.fn()];
		const stopFirst = hostApi.takeSongs(first);
		const stopSecond = hostApi.takeSongs(second);
		const over = { kind: 'over', x: 3, y: 4, shift: true, copy: false, fromHere: false } as const;
		vi.spyOn(console, 'error').mockImplementation(() => {});
		first.mockImplementationOnce(() => {
			throw new Error('oops');
		});

		tell({ kind: 'songsDragged', drag: over });
		await vi.waitFor(() => expect(second).toHaveBeenCalledExactlyOnceWith(over));
		expect(first).toHaveBeenCalledExactlyOnceWith(over);
		stopFirst();
		tell({ kind: 'songsDragged', drag: { kind: 'left' } });
		await vi.waitFor(() => expect(second).toHaveBeenLastCalledWith({ kind: 'left' }));
		stopSecond();

		expect(first).toHaveBeenCalledOnce();
		expect((await asked(2)).map(({ kind }) => kind)).toEqual(['takeSongs', 'stopTakingSongs']);
	});

	it('says in the console why it gets no songs', async () => {
		const log = vi.spyOn(console, 'error').mockImplementation(() => {});
		hostApi.takeSongs(() => {});
		const [{ id }] = await asked(1);

		tell({ kind: 'refused', id, error: { kind: 'denied' } });

		await vi.waitFor(() => expect(log).toHaveBeenCalledOnce());
		expect(log.mock.calls[0][1]).toMatchObject({ kind: 'denied' });
	});

	it('says in the console why it shows no meter', async () => {
		const log = vi.spyOn(console, 'error').mockImplementation(() => {});
		vi.stubGlobal(
			'IntersectionObserver',
			class {
				observe() {}
				disconnect() {}
			}
		);
		const source = { instance: 'deck-a', interface: DECK };
		const hide = hostApi.showMeter(document.createElement('div'), source);
		const [request] = await asked(1);
		expect(request).toEqual({ id: request.id, kind: 'showMeter', source });

		tell({ kind: 'refused', id: request.id, error: { kind: 'denied' } });
		await vi.waitFor(() => expect(log).toHaveBeenCalledOnce());
		expect(log.mock.calls[0][0]).toContain('showMeter');
		expect(log.mock.calls[0][1]).toMatchObject({ kind: 'denied' });

		hide();
		await settled();
		expect(requests).toHaveLength(1);
		vi.unstubAllGlobals();
	});

	it('knows its instance', () => {
		expect(hostApi.instanceId).toBe('jingles-1');
	});

	it('has the language of the app, and the texts of the module for it', () => {
		expect(loadTexts).toHaveBeenCalledExactlyOnceWith('nl');
		expect(hostApi.language).toBe('nl');
		expect(hostApi.text('play')).toBe('the play');
		expect(document.documentElement.lang).toBe('en');
	});

	it('comes with the theme on the page, which follows that of the app', async () => {
		const { style } = document.documentElement;
		expect(style.getPropertyValue('--color-primary-900')).toBe('#243741');
		expect(style.getPropertyValue('--color-primary-100')).toBe('#e1ebef');

		tell({
			kind: 'themed',
			theme: { '--color-primary-900': 'white', '--color-primary-100': 'black' }
		});
		await settled();

		expect(style.getPropertyValue('--color-primary-900')).toBe('white');
		expect(style.getPropertyValue('--color-primary-100')).toBe('black');
	});

	it('sends commands, and gives each its own answer', async () => {
		const play = hostApi.rpc('deck-a', DECK, 'play');
		const seek = hostApi.rpc('deck-a', DECK, 'seek', { seconds: 3 });
		const [first, second] = await asked(2);

		expect(first).toEqual({
			id: expect.any(Number),
			kind: 'rpc',
			instanceId: 'deck-a',
			interface: DECK,
			command: 'play',
			payload: {}
		});
		expect(second).toMatchObject({ command: 'seek', payload: { seconds: 3 } });
		tell({ kind: 'answered', id: second.id, value: { at: 3 } });
		tell({ kind: 'answered', id: first.id, value: null });

		await expect(play).resolves.toBeNull();
		await expect(seek).resolves.toEqual({ at: 3 });
	});

	it('rejects with why a command was refused', async () => {
		const refused = [
			hostApi.rpc('deck-a', DECK, 'play'),
			hostApi.rpc('deck-a', DECK, 'load', { song: 'a' }),
			hostApi.rpc('deck-a', DECK, 'seek', { seconds: NaN })
		];
		const [play, load, seek] = await asked(3);
		tell({ kind: 'refused', id: play.id, error: { kind: 'denied' } });
		tell({ kind: 'refused', id: load.id, error: { kind: 'failed', reason: 'playing' } });
		const problem = 'the field seconds is no number';
		tell({ kind: 'refused', id: seek.id, error: { kind: 'wrongPayload', problem } });

		const errors = (await Promise.allSettled(refused)).map(
			(outcome) => (outcome as PromiseRejectedResult).reason
		);

		expect(errors.map(String)).toEqual([
			'HostError: denied',
			'HostError: playing',
			`HostError: ${problem}`
		]);
		expect(errors.map(({ kind, reason }) => ({ kind, reason }))).toEqual([
			{ kind: 'denied' },
			{ kind: 'failed', reason: 'playing' },
			{ kind: 'wrongPayload' }
		]);
	});

	it('sends nothing that is too large or can not be a command', async () => {
		const tooLarge = hostApi.rpc('deck-a', DECK, 'load', { song: 'x'.repeat(2 << 20) });
		await expect(tooLarge).rejects.toMatchObject({ name: 'HostError', kind: 'tooLarge' });
		const wrong = hostApi.rpc(undefined as unknown as string, DECK, 'play');
		await expect(wrong).rejects.toThrow(TypeError);

		await settled();
		expect(requests).toEqual([]);
	});

	const position = { epoch: 1, seq: 5 };
	const deckA = { instance: 'deck-a', interface: DECK };
	const everything: StoreUpdate = {
		messages: [
			{ kind: 'snapshot', ...position, entries: [{ ...deckA, state: { isPlaying: false } }] },
			{ kind: 'patch', ...position, ...deckA, changes: { isPlaying: true } },
			{ kind: 'event', ...position, ...deckA, event: 'ended', payload: { loadId: 1 } },
			{ kind: 'removed', ...position, ...deckA }
		],
		live: [
			{ ...deckA, field: 'position', value: 1.5 },
			{ instance: 'deck-b', interface: DECK, field: 'position', value: 7 },
			{ ...deckA, field: 'level', value: [0.1, 0.2] }
		]
	};

	it('gives the state as messages, and asks for more once the module has them', async () => {
		const received: StateMessage[] = [];
		hostApi.state.subscribe([DECK], (message) => received.push(message));
		const [subscribe] = await asked(1);
		expect(subscribe).toEqual({ id: subscribe.id, kind: 'subscribe', interfaces: [DECK] });

		tell({ kind: 'updated', id: subscribe.id, update: everything });

		expect((await asked(2))[1]).toEqual({ id: subscribe.id, kind: 'acknowledge' });
		expect(received).toEqual([
			{ kind: 'snapshot', entries: [{ ...deckA, state: { isPlaying: false } }] },
			{ kind: 'patch', ...deckA, changes: { isPlaying: true } },
			{ kind: 'event', ...deckA, event: 'ended', payload: { loadId: 1 } },
			{ kind: 'removed', ...deckA },
			{ kind: 'live', ...deckA, changes: { position: 1.5, level: [0.1, 0.2] } },
			{ kind: 'live', instance: 'deck-b', interface: DECK, changes: { position: 7 } }
		]);
	});

	it('goes on after an error in a listener, and says what it was', async () => {
		const consoleError = vi.spyOn(console, 'error').mockReturnValue();
		const failure = new Error('no such button');
		const listener = vi.fn(() => {
			throw failure;
		});
		hostApi.state.subscribe([DECK], listener);
		const [{ id }] = await asked(1);

		tell({ kind: 'updated', id, update: everything });

		expect((await asked(2))[1].kind).toBe('acknowledge');
		expect(listener).toHaveBeenCalledTimes(6);
		expect(consoleError).toHaveBeenCalledTimes(6);
		expect(consoleError).toHaveBeenCalledWith(expect.any(String), failure);
	});

	it('hears nothing more once it stops, also halfway an update', async () => {
		const received: string[] = [];
		const stop = hostApi.state.subscribe([DECK], ({ kind }) => {
			received.push(kind);
			stop();
		});
		const [{ id }] = await asked(1);

		tell({ kind: 'updated', id, update: everything });
		tell({ kind: 'updated', id, update: everything });
		await settled();
		stop();
		await settled();

		expect(received).toEqual(['snapshot']);
		expect(requests.slice(1)).toEqual([{ id, kind: 'unsubscribe' }]);
	});

	it('says so when the module may not follow an interface', async () => {
		const consoleError = vi.spyOn(console, 'error').mockReturnValue();
		hostApi.state.subscribe([DECK], vi.fn());
		const [{ id }] = await asked(1);

		tell({ kind: 'refused', id, error: { kind: 'denied' } });

		await vi.waitFor(() => expect(consoleError).toHaveBeenCalledOnce());
		const error = expect.objectContaining({ name: 'HostError', kind: 'denied' });
		expect(consoleError).toHaveBeenCalledWith(expect.any(String), error);
	});

	it('shows a message and closes it', async () => {
		const toast = { kind: 'warning', text: 'No more jingles.' } as const;
		const close = hostApi.showToast(toast);
		close();

		const [show, end] = await asked(2);
		expect(show).toEqual({ id: show.id, kind: 'showToast', toast });
		expect(end).toEqual({ id: show.id, kind: 'closeToast' });
	});

	it('gets the frame of the engine exactly, also after years, and hears that there is none', async () => {
		const reads = [hostApi.engine.now(), hostApi.engine.now()];
		const [first, second] = await asked(2);
		expect(first).toEqual({ id: first.id, kind: 'engineNow' });

		const afterAThousandYears = 48_000 * 31_557_600_000 + 1;
		tell({ kind: 'answered', id: first.id, value: afterAThousandYears });
		tell({ kind: 'refused', id: second.id, error: { kind: 'unavailable' } });

		await expect(reads[0]).resolves.toBe(1_514_764_800_000_001);
		await expect(reads[1]).rejects.toMatchObject({ name: 'HostError', kind: 'unavailable' });
	});

	it('names its window, and hears which name was free', async () => {
		const named = hostApi.windowName.set('Headphones');
		const free = hostApi.windowName.setFirstFree(['A', 'B']);
		const none = hostApi.windowName.setFirstFree(['A']);
		const [set, first, second] = await asked(3);
		expect(set).toEqual({ id: set.id, kind: 'nameWindow', name: { text: 'Headphones' } });
		expect(first).toEqual({
			id: first.id,
			kind: 'nameWindow',
			name: { firstFreeOf: ['A', 'B'] }
		});
		expect(second).toMatchObject({ name: { firstFreeOf: ['A'] } });

		tell({ kind: 'answered', id: set.id, value: 'Headphones' });
		tell({ kind: 'answered', id: first.id, value: 'B' });
		tell({ kind: 'answered', id: second.id, value: null });

		await expect(named).resolves.toBeUndefined();
		await expect(free).resolves.toBe('B');
		await expect(none).resolves.toBeNull();
	});

	it('refuses a name for its window that is not a text', async () => {
		const set = hostApi.windowName.set as (name: unknown) => Promise<void>;

		await expect(set(new Date())).rejects.toThrow(TypeError);
		await expect(set(undefined)).rejects.toThrow(TypeError);
	});

	it('gets the cover of a song as a JPEG, and null without one', async () => {
		const covers = [hostApi.coverArt('song-1', 64), hostApi.coverArt('song-2', 256)];
		const [first, second] = await asked(2);
		expect(first).toEqual({ id: first.id, kind: 'coverArt', songId: 'song-1', size: 64 });
		tell({ kind: 'answered', id: first.id, value: new Uint8Array([1, 2, 3]).buffer });
		tell({ kind: 'answered', id: second.id, value: null });

		const [cover, none] = await Promise.all(covers);

		expect(cover).toMatchObject({ type: 'image/jpeg', size: 3 });
		expect(none).toBeNull();
	});

	it('asks a question, and opens a dialog with a page', async () => {
		const question = { text: 'Delete it?', confirm: 'Delete', cancel: 'Keep' };
		const dialog = { title: 'Rename', width: 320, height: 160, value: { name: 'Intro' } };
		const answers = [hostApi.ask(question), hostApi.openDialog(dialog), hostApi.openDialog(dialog)];
		const [ask, open, openAndClose] = await asked(3);
		expect(ask).toEqual({ id: ask.id, kind: 'ask', question });
		expect(open).toEqual({ id: open.id, kind: 'openDialog', dialog });

		tell({ kind: 'answered', id: ask.id, value: true });
		tell({ kind: 'answered', id: open.id, value: { name: 'Outro' } });
		tell({ kind: 'answered', id: openAndClose.id, value: undefined });

		await expect(Promise.all(answers)).resolves.toEqual([true, { name: 'Outro' }, undefined]);
	});

	it('gives the focus back to the control that opened a dialog', async () => {
		document.body.innerHTML = '<button>Delete</button><input />';
		const button = document.querySelector('button')!;
		button.focus();
		void hostApi.ask({ text: 'Delete it?', confirm: 'Delete', cancel: 'Keep' });
		// As WebKitGTK does when the dialog gets the focus.
		button.blur();

		window.dispatchEvent(new FocusEvent('focus'));
		expect(button).toHaveFocus();

		button.blur();
		window.dispatchEvent(new FocusEvent('focus'));
		expect(document.body).toHaveFocus();
		document.body.replaceChildren();
	});

	it('says why a dialog does not open', async () => {
		const refused = hostApi.openDialog({ width: 320, height: 160 });
		const [{ id }] = await asked(1);
		tell({ kind: 'refused', id, error: { kind: 'busy' } });
		await expect(refused).rejects.toMatchObject({ name: 'HostError', kind: 'busy' });

		const value = 'x'.repeat(70_000);
		await expect(hostApi.openDialog({ width: 320, height: 160, value })).rejects.toMatchObject({
			kind: 'tooLarge'
		});
		await expect(hostApi.openDialog({ width: 20, height: 160 })).rejects.toThrow(TypeError);
		expect(requests).toHaveLength(1);
	});
});

describe('hostApi in a dialog that the module opened', () => {
	let dialogApi: DialogHostApi;

	beforeEach(async () => {
		const { port1, port2 } = new MessageChannel();
		host = port1;
		requests = [];
		host.onmessage = ({ data }) => requests.push(JSON.parse(data));
		const connected = connectHostApi<DialogHostApi>(port2, loadTexts);
		const dialog = { value: { name: 'Intro' } };
		tell({ kind: 'connected', instanceId: 'jingles-1', language: 'nl', theme: {}, dialog });
		dialogApi = await connected;
	});

	afterEach(() => {
		host.close();
		document.documentElement.removeAttribute('lang');
	});

	it('has what every page has and the dialog, and nothing of a window', () => {
		expect(Object.keys(dialogApi).sort()).toEqual([
			'dialog',
			'engine',
			'instanceId',
			'language',
			'rpc',
			'state',
			'text'
		]);
		expect(dialogApi.dialog.value).toEqual({ name: 'Intro' });
	});

	it('says that something is not saved, and closes with an answer or without one', async () => {
		dialogApi.dialog.setUnsaved(true);
		dialogApi.dialog.close({ name: 'Outro' });
		dialogApi.dialog.close();

		const [unsaved, close, closeOnly] = await asked(3);
		expect(unsaved).toEqual({ id: unsaved.id, kind: 'setUnsaved', unsaved: true });
		expect(close).toEqual({ id: close.id, kind: 'closeDialog', answer: { name: 'Outro' } });
		expect(closeOnly).toEqual({ id: closeOnly.id, kind: 'closeDialog' });
	});

	describe('and the keyboard', () => {
		/** Returns whether the browser goes on with the key, for what has the focus by then. */
		const press = (key: string) =>
			(document.activeElement ?? document.body).dispatchEvent(
				new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
			);
		const control = (name: string) => document.querySelector<HTMLElement>(name)!;

		beforeEach(() => {
			document.body.innerHTML = '<button>Clear</button><input /><textarea autofocus></textarea>';
		});

		afterEach(() => document.body.replaceChildren());

		it('starts in the field that wants it, or else in the first control', () => {
			window.dispatchEvent(new FocusEvent('focus'));
			expect(control('textarea')).toHaveFocus();

			control('textarea').remove();
			window.dispatchEvent(new FocusEvent('focus'));
			expect(control('button')).toHaveFocus();
		});

		it('goes there with the first key where the browser did not let it before', () => {
			press('Tab');
			press('Escape');
			expect(document.body).toHaveFocus();

			expect(press('a')).toBe(true);

			expect(control('textarea')).toHaveFocus();
		});

		it('presses no button that did not show the focus yet with Enter', () => {
			control('textarea').remove();

			expect(press('Enter')).toBe(false);
			expect(control('button')).toHaveFocus();

			expect(press('Enter')).toBe(true);
		});

		it('leaves Enter to a text field', () => {
			expect(press('Enter')).toBe(true);

			expect(control('textarea')).toHaveFocus();
		});

		it('stays where the user has put it', () => {
			control('input').focus();

			window.dispatchEvent(new FocusEvent('focus'));
			press('a');

			expect(control('input')).toHaveFocus();
		});
	});

	it('passes Escape on', async () => {
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }));

		expect((await asked(1))[0]).toMatchObject({ kind: 'escape' });
	});
});

describe('hostApi in the settings dialog', () => {
	let settingsApi: SettingsHostApi;

	beforeEach(async () => {
		const { port1, port2 } = new MessageChannel();
		host = port1;
		requests = [];
		host.onmessage = ({ data }) => requests.push(JSON.parse(data));
		const connected = connectHostApi<SettingsHostApi>(port2, loadTexts);
		const settings = { fade: 3 };
		tell({ kind: 'connected', instanceId: 'jingles-1', language: 'nl', theme: {}, settings });
		settingsApi = await connected;
	});

	afterEach(() => {
		host.close();
		document.documentElement.removeAttribute('lang');
		vi.restoreAllMocks();
	});

	it('has what every page has and the settings, and nothing of a window', () => {
		expect(Object.keys(settingsApi).sort()).toEqual([
			'engine',
			'instanceId',
			'language',
			'rpc',
			'settings',
			'state',
			'text'
		]);
		expect(settingsApi.text('play')).toBe('the play');
	});

	it('tells the values at once and after every change, until the page stops listening', async () => {
		const [first, second] = [vi.fn(), vi.fn()];
		vi.spyOn(console, 'error').mockImplementation(() => {});
		first.mockImplementationOnce(() => {
			throw new Error('oops');
		});

		const stopFirst = settingsApi.settings.follow(first);
		settingsApi.settings.follow(second);
		expect(first).toHaveBeenLastCalledWith({ fade: 3 });
		expect(second).toHaveBeenLastCalledWith({ fade: 3 });

		tell({ kind: 'settingsChanged', values: { fade: 4 } });
		await vi.waitFor(() => expect(second).toHaveBeenLastCalledWith({ fade: 4 }));
		expect(first).toHaveBeenLastCalledWith({ fade: 4 });

		stopFirst();
		tell({ kind: 'settingsChanged', values: { fade: 5 } });
		await vi.waitFor(() => expect(second).toHaveBeenLastCalledWith({ fade: 5 }));
		expect(first).toHaveBeenCalledTimes(2);
	});

	it('saves a setting, and says why one is refused', async () => {
		const saved = settingsApi.settings.save('fade', 5);
		const refused = settingsApi.settings.save('fade', 500);
		const [save, wrong] = await asked(2);
		expect(save).toEqual({ id: save.id, kind: 'saveSetting', key: 'fade', value: 5 });

		tell({ kind: 'answered', id: save.id, value: null });
		tell({ kind: 'refused', id: wrong.id, error: { kind: 'wrongPayload', problem: 'too much' } });

		await expect(saved).resolves.toBeUndefined();
		await expect(refused).rejects.toMatchObject({ kind: 'wrongPayload', message: 'too much' });
	});

	it('passes Escape on, unless the module has a use for it', async () => {
		document.body.innerHTML = '<input id="menu" /><input id="list" /><input id="plain" />';
		const place = (id: string) => document.querySelector(`#${id}`)!;
		place('menu').addEventListener('keydown', (event) => event.preventDefault());
		place('list').addEventListener('keydown', (event) => event.stopPropagation());
		const press = (id: string, key: string) =>
			place(id).dispatchEvent(
				new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
			);

		press('menu', 'Escape');
		press('list', 'Escape');
		press('plain', 'Enter');
		await settled();
		expect(requests).toEqual([]);
		press('plain', 'Escape');

		const [request] = await asked(1);
		expect(request).toEqual({ id: request.id, kind: 'escape' });
		document.body.innerHTML = '';
	});

	it('says that something is not saved', async () => {
		settingsApi.settings.setUnsaved(true);

		const [request] = await asked(1);
		expect(request).toMatchObject({ kind: 'setUnsaved', unsaved: true });
	});
});
