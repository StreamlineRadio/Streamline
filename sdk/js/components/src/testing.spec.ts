import { beforeEach, describe, expect, it, vi } from 'vitest';
import { followState } from './follow-state';
import type { StateMessage } from './host-api';
import { fakeHostApi, type FakeHostApi } from './testing';

const DECK = 'streamline:deck@1';
const LIBRARY = 'streamline:library@1';
const PLAYLIST = 'com.alice:playlist@1';

const deck1 = { instance: 'deck-1', interface: DECK };

beforeEach(() => {
	document.documentElement.removeAttribute('lang');
	document.documentElement.removeAttribute('style');
});

describe('the state of a fake hostApi', () => {
	it('is what a test set before and after the window followed it', () => {
		const fake = fakeHostApi();
		fake.setState('deck-1', DECK, { isPlaying: false, volume: 1 });
		const listener = vi.fn();

		followState(fake.hostApi, DECK, listener);
		expect(listener).toHaveBeenLastCalledWith(
			new Map([['deck-1', { isPlaying: false, volume: 1 }]])
		);

		fake.setState('deck-1', DECK, { isPlaying: true });
		expect(listener).toHaveBeenLastCalledWith(
			new Map([['deck-1', { isPlaying: true, volume: 1 }]])
		);

		fake.removeState('deck-1', DECK);
		expect(listener).toHaveBeenLastCalledWith(new Map());
	});

	it('comes in the messages that Streamline sends', () => {
		const fake = fakeHostApi();
		const messages: StateMessage[] = [];
		fake.hostApi.state.subscribe([DECK], (message) => messages.push(message as StateMessage));

		fake.setState('deck-1', DECK, { isPlaying: true });
		fake.sendEvent('deck-1', DECK, 'ended', { loadId: 3 });
		fake.removeState('deck-1', DECK);

		expect(messages).toEqual([
			{ kind: 'snapshot', entries: [] },
			{ kind: 'patch', ...deck1, changes: { isPlaying: true } },
			{ kind: 'event', ...deck1, event: 'ended', payload: { loadId: 3 } },
			{ kind: 'removed', ...deck1 }
		]);
	});

	it('only goes to who follows that interface, until they stop', () => {
		const fake = fakeHostApi();
		fake.setState('library', LIBRARY, { revision: 1 });
		const listener = vi.fn();
		const stop = fake.hostApi.state.subscribe([DECK], listener);

		fake.setState('library', LIBRARY, { revision: 2 });
		expect(listener).toHaveBeenCalledExactlyOnceWith({ kind: 'snapshot', entries: [] });

		stop();
		fake.setState('deck-1', DECK, { isPlaying: true });
		expect(listener).toHaveBeenCalledOnce();
	});

	it('can be of another plugin', () => {
		const fake = fakeHostApi();
		const listener = vi.fn();
		followState(fake.hostApi, PLAYLIST, listener);

		fake.setState('list-1', PLAYLIST, { songs: ['a'] });
		fake.sendEvent('list-1', PLAYLIST, 'cleared', null);

		expect(listener).toHaveBeenLastCalledWith(new Map([['list-1', { songs: ['a'] }]]));
	});
});

describe('the commands of a fake hostApi', () => {
	it('are kept in the order in which the window sent them, and give null', async () => {
		const fake = fakeHostApi();

		await expect(fake.hostApi.rpc('deck-1', DECK, 'play')).resolves.toBeNull();
		void fake.hostApi.rpc('deck-1', DECK, 'seek', { seconds: 3 });

		expect(fake.commands).toEqual([
			{ ...deck1, command: 'play', payload: {} },
			{ ...deck1, command: 'seek', payload: { seconds: 3 } }
		]);
	});

	it('keep the payload as it was sent, as JSON', () => {
		const fake = fakeHostApi();
		const songs = ['a'];

		void fake.hostApi.rpc('library', LIBRARY, 'removeSongs', { songs });
		songs.push('b');

		expect(fake.commands[0].payload).toEqual({ songs: ['a'] });
	});

	it('get the answer that a test gives, and are refused when that throws', async () => {
		const fake = fakeHostApi();
		fake.answer(DECK, 'load', ({ song }) => song.length);
		fake.answer(DECK, 'play', () => {
			throw new Error('playing');
		});

		await expect(fake.hostApi.rpc('deck-1', DECK, 'load', { song: 'abc' })).resolves.toBe(3);
		await expect(fake.hostApi.rpc('deck-1', DECK, 'play')).rejects.toThrow('playing');
		await expect(fake.hostApi.rpc('deck-1', DECK, 'pause')).resolves.toBeNull();
		expect(fake.commands).toHaveLength(3);
	});
});

describe('the language of a fake hostApi', () => {
	const messages = {
		en: { play: 'Play', added: '{count} added to {folder}', stop: 'Stop' },
		nl: { play: 'Afspelen', added: '{count} toegevoegd aan {folder}', stop: '' }
	};

	it('picks the texts as Streamline does', () => {
		const { hostApi } = fakeHostApi({ language: 'nl', messages });

		expect(hostApi.language).toBe('nl');
		expect(document.documentElement.lang).toBe('nl');
		expect(hostApi.text('play')).toBe('Afspelen');
		expect(hostApi.text('added', { count: 3, folder: 'Intro' })).toBe('3 toegevoegd aan Intro');
		expect(hostApi.text('added', { count: 3 })).toBe('3 toegevoegd aan {folder}');
		expect(hostApi.text('stop')).toBe('Stop');
		expect(hostApi.text('gone')).toBe('gone');
	});

	it('is English when the plugin has no texts for it, and when a test names none', () => {
		const german = fakeHostApi({ language: 'de', messages }).hostApi;
		expect(german.text('play')).toBe('Play');
		expect(document.documentElement.lang).toBe('en');

		const plain = fakeHostApi().hostApi;
		expect(plain.language).toBe('en');
		expect(plain.text('play')).toBe('play');
	});
});

describe('the rest of a fake hostApi', () => {
	it('has the instance and the colors that a test gives', () => {
		const fake = fakeHostApi({
			instanceId: 'jingles-1',
			theme: { '--color-primary-100': 'white' }
		});

		expect(fake.hostApi.instanceId).toBe('jingles-1');
		expect(document.documentElement.style.getPropertyValue('--color-primary-100')).toBe('white');
		expect(fakeHostApi().hostApi.instanceId).toBe('window-1');
	});

	it('keeps the messages that are open', () => {
		const fake = fakeHostApi();

		const close = fake.hostApi.showToast({ kind: 'info', text: 'Hello' });
		fake.hostApi.showToast({ kind: 'error', text: 'No' });
		close();
		close();

		expect(fake.toasts).toEqual([{ kind: 'error', text: 'No' }]);
	});

	it('cancels a question, closes a dialog and has nothing to drag, draw or show', async () => {
		const { hostApi } = fakeHostApi();
		const element = document.createElement('div');

		const question = { text: 'Sure?', confirm: 'Yes', cancel: 'No' };
		await expect(hostApi.ask(question)).resolves.toBe(false);
		await expect(hostApi.openDialog({ width: 320, height: 84 })).resolves.toBeUndefined();
		await expect(hostApi.coverArt('a', 64)).resolves.toBeNull();
		for (const stop of [
			hostApi.dragSongs(element, () => []),
			hostApi.takeSongs(() => {}),
			hostApi.showMeter(element, deck1)
		]) {
			expect(stop).not.toThrow();
		}
	});
});

/** `pnpm check` reads what is in here. Nothing runs it. */
const inATest = (test: (fake: FakeHostApi) => void) => void test;

describe('the types of a fake hostApi', () => {
	it('refuse what Streamline does not have', () => {
		inATest((fake) => {
			// @ts-expect-error it is `isPlaying`
			fake.setState('deck-1', DECK, { playing: true });
			// @ts-expect-error it is a number
			fake.setState('deck-1', DECK, { volume: 'loud' });
			// @ts-expect-error it is `streamline:deck@1`
			fake.setState('deck-1', 'streamline:dekc@1', {});
			// @ts-expect-error it is `streamline:deck@1`
			fake.removeState('deck-1', 'streamline:dekc@1');
			// @ts-expect-error a deck has no such event
			fake.sendEvent('deck-1', DECK, 'started', {});
			// @ts-expect-error it says which load ended
			fake.sendEvent('deck-1', DECK, 'ended', {});
			// @ts-expect-error the master has no events
			fake.sendEvent('master', 'streamline:master@1', 'ended', { loadId: 1 });
			// @ts-expect-error the command is `play`
			fake.answer(DECK, 'pley', () => null);
			// @ts-expect-error a load gives a number
			fake.answer(DECK, 'load', () => 'one');
			// @ts-expect-error the command is `play`
			void fake.hostApi.rpc('deck-1', DECK, 'pley');
		});
	});
});
