import { describe, expect, it } from 'vitest';
import { readRequest, writeRequest, type PageRequest } from './port-messages';

const MEBIBYTE = 1 << 20;

const SONG = 'd2cb26a4358f79c069d3542f5dfec22b';
const AT = { x: 3, y: 4, shift: false, copy: true };
const BOX = { x: -3.5, y: 4, width: 12, height: 80 };
/** The browser lays nothing out past this, so a list can be this long. */
const FARTHEST = 2 ** 25;
const LONGEST = { x: 0, y: -FARTHEST, width: 12, height: FARTHEST };

const QUESTION = { text: 'Delete "Intro"?', confirm: 'Delete', cancel: 'Keep' };
const DIALOG = { width: 320, height: 160 };

const rpc = (payload: unknown): PageRequest => ({
	id: 1,
	kind: 'rpc',
	instanceId: 'deck-a',
	interface: 'streamline:deck@1',
	command: 'play',
	payload
});

describe('the requests of a page', () => {
	it.each<PageRequest>([
		rpc({ seconds: 3 }),
		{ id: 2, kind: 'coverArt', songId: 'song', size: 256 },
		{ id: 3, kind: 'subscribe', interfaces: ['streamline:deck@1'] },
		{ id: 3, kind: 'acknowledge' },
		{ id: 3, kind: 'unsubscribe' },
		{ id: 4, kind: 'showToast', toast: { kind: 'error', text: 'No.', lasting: true } },
		{ id: 4, kind: 'closeToast' },
		{ id: 5, kind: 'pressSongs' },
		{ id: 5, kind: 'dragSongs', songIds: [SONG, SONG], at: AT },
		{ id: 5, kind: 'moveSongs', at: { ...AT, x: -20.5 } },
		{ id: 5, kind: 'dropSongs', at: AT },
		{ id: 5, kind: 'cancelSongs' },
		{ id: 6, kind: 'takeSongs' },
		{ id: 6, kind: 'stopTakingSongs' },
		{ id: 7, kind: 'showMeter', source: { instance: 'deck-1', interface: 'streamline:deck@1' } },
		{ id: 7, kind: 'moveMeter', place: { box: BOX, shown: BOX } },
		{ id: 7, kind: 'moveMeter', place: { box: BOX, shown: null } },
		{ id: 7, kind: 'moveMeter', place: { box: LONGEST, shown: BOX } },
		{ id: 7, kind: 'hideMeter' },
		{ id: 8, kind: 'saveSetting', key: 'fade', value: 0.5 },
		{ id: 8, kind: 'saveSetting', key: 'titles', value: false },
		{ id: 8, kind: 'saveSetting', key: 'greeting', value: '' },
		{ id: 9, kind: 'setUnsaved', unsaved: true },
		{ id: 9, kind: 'escape' },
		{ id: 10, kind: 'ask', question: QUESTION },
		{ id: 10, kind: 'ask', question: { ...QUESTION, title: 'Jingles', destructive: true } },
		{ id: 11, kind: 'openDialog', dialog: DIALOG },
		{ id: 11, kind: 'openDialog', dialog: { ...DIALOG, title: 'Rename', value: { songs: [1] } } },
		{ id: 11, kind: 'openDialog', dialog: { width: 160, height: 40, value: null } },
		{ id: 11, kind: 'openDialog', dialog: { width: 900, height: 600 } },
		{ id: 12, kind: 'closeDialog' },
		{ id: 12, kind: 'closeDialog', answer: { name: 'Outro' } },
		{ id: 13, kind: 'nameWindow', name: { text: '' } },
		{ id: 13, kind: 'nameWindow', name: { firstFreeOf: ['A', 'B'] } },
		{ id: 14, kind: 'engineNow' }
	])('come out as they went in: $kind', (request) => {
		expect(readRequest(writeRequest(request))).toEqual(request);
	});

	it('fit a payload of 1 MiB, and nothing much longer', () => {
		const largest = rpc('x'.repeat(MEBIBYTE - 2));
		expect(readRequest(writeRequest(largest))).toEqual(largest);

		const tooLarge = rpc('x'.repeat(MEBIBYTE + 4096));
		expect(writeRequest(tooLarge)).toBeUndefined();
		expect(readRequest(JSON.stringify(tooLarge))).toBeUndefined();
	});

	it('take a small value to a dialog and back', () => {
		const withValue = (length: number): PageRequest[] => [
			{ id: 1, kind: 'openDialog', dialog: { ...DIALOG, value: 'x'.repeat(length) } },
			{ id: 1, kind: 'closeDialog', answer: 'x'.repeat(length) }
		];
		for (const request of withValue(64_000)) {
			expect(readRequest(writeRequest(request))).toEqual(request);
		}
		for (const request of withValue(70_000)) {
			expect(writeRequest(request)).toBeUndefined();
			expect(readRequest(JSON.stringify(request))).toBeUndefined();
		}
	});

	it.each([
		{ ...rpc({}), instanceId: undefined },
		{ id: 1, kind: 'coverArt', songId: 'song', size: 1024 },
		{ id: 1, kind: 'saveSetting', key: 7, value: true },
		{ id: 1, kind: 'saveSetting', key: 'fade' },
		{ id: 1, kind: 'saveSetting', key: 'fade', value: null },
		{ id: 1, kind: 'saveSetting', key: 'fade', value: Infinity },
		{ id: 1, kind: 'saveSetting', key: 'fade', value: { fade: 1 } },
		{ id: 1, kind: 'setUnsaved', unsaved: 'yes' },
		{ id: 1, kind: 'coverArt', songId: 7, size: 64 },
		{ id: 1, kind: 'subscribe', interfaces: 'streamline:deck@1' },
		{ id: 1, kind: 'subscribe', interfaces: [7] },
		{ id: 1, kind: 'showToast', toast: { kind: 'fatal', text: 'No.' } },
		{ id: 1, kind: 'showToast', toast: { kind: 'info', text: { html: '' } } },
		{ id: 1, kind: 'showToast' },
		{ id: 1, kind: 'dragSongs', songIds: [], at: AT },
		{ id: 1, kind: 'dragSongs', songIds: [SONG, '/music/song.mp3'], at: AT },
		{ id: 1, kind: 'dragSongs', songIds: [SONG] },
		{ id: 1, kind: 'dropSongs', at: { ...AT, x: null } },
		{ id: 1, kind: 'moveSongs', at: { ...AT, shift: 1 } },
		{ id: 1, kind: 'showMeter', source: { instance: 'deck-1' } },
		{ id: 1, kind: 'showMeter' },
		{ id: 1, kind: 'moveMeter', place: { box: BOX } },
		{ id: 1, kind: 'moveMeter', place: { box: { ...BOX, width: -1 }, shown: null } },
		{ id: 1, kind: 'moveMeter', place: { box: { ...BOX, x: Infinity }, shown: null } },
		{ id: 1, kind: 'moveMeter', place: { box: BOX, shown: { ...BOX, y: '0' } } },
		{ id: 1, kind: 'moveMeter', place: { box: { ...BOX, y: -1e17, height: 1e18 }, shown: BOX } },
		{ id: 1, kind: 'moveMeter', place: { box: { ...BOX, y: 1.7e308 }, shown: BOX } },
		{ id: 1, kind: 'moveMeter', place: { box: { ...BOX, width: FARTHEST + 1 }, shown: BOX } },
		{ id: 1, kind: 'moveMeter', place: { box: BOX, shown: { ...BOX, x: -FARTHEST - 1 } } },
		{ id: 1, kind: 'moveSongs', at: { ...AT, x: 1.7e308 } },
		{ id: 1, kind: 'ask' },
		{ id: 1, kind: 'ask', question: { ...QUESTION, text: undefined } },
		{ id: 1, kind: 'ask', question: { ...QUESTION, confirm: 7 } },
		{ id: 1, kind: 'ask', question: { ...QUESTION, cancel: { html: '' } } },
		{ id: 1, kind: 'ask', question: { ...QUESTION, title: 7 } },
		{ id: 1, kind: 'ask', question: { ...QUESTION, destructive: 'yes' } },
		{ id: 1, kind: 'openDialog' },
		{ id: 1, kind: 'openDialog', dialog: { height: 160 } },
		{ id: 1, kind: 'openDialog', dialog: { ...DIALOG, width: 159 } },
		{ id: 1, kind: 'openDialog', dialog: { ...DIALOG, width: 901 } },
		{ id: 1, kind: 'openDialog', dialog: { ...DIALOG, height: 39 } },
		{ id: 1, kind: 'openDialog', dialog: { ...DIALOG, height: 601 } },
		{ id: 1, kind: 'openDialog', dialog: { ...DIALOG, height: '160' } },
		{ id: 1, kind: 'openDialog', dialog: { ...DIALOG, title: 7 } },
		{ id: 1, kind: 'nameWindow' },
		{ id: 1, kind: 'nameWindow', name: 'Main' },
		{ id: 1, kind: 'nameWindow', name: {} },
		{ id: 1, kind: 'nameWindow', name: { text: 7 } },
		{ id: 1, kind: 'nameWindow', name: { text: { html: '' } } },
		{ id: 1, kind: 'nameWindow', name: { firstFreeOf: 'ABC' } },
		{ id: 1, kind: 'nameWindow', name: { firstFreeOf: ['A', 7] } },
		{ id: 1, kind: 'reboot' },
		{ id: 'one', kind: 'acknowledge' },
		null
	])('with something else in them are neither sent nor read: %j', (request) => {
		expect(() => writeRequest(request as PageRequest)).toThrow(TypeError);
		expect(readRequest(JSON.stringify(request))).toBeUndefined();
	});

	it('are text, and no other data', () => {
		expect(readRequest(rpc({}))).toBeUndefined();
		expect(readRequest('{')).toBeUndefined();
	});
});
