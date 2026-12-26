import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SongDrag, addSongTarget } from '../lib/song-drag';
import type { HostMessage, PageQuestion } from '../module-page/port-messages';
import { PageSongDrags } from './page-song-drags';

const { commands } = vi.hoisted(() => ({ commands: { moduleMayDragSongs: vi.fn() } }));
vi.mock('../lib/bindings', () => ({ commands }));

const SONG = 'd2cb26a4358f79c069d3542f5dfec22b';
const point = (x: number, y = 0, held = {}) => ({ x, y, shift: false, copy: false, ...held });
/** What the deck hears of a place: the songs are never its own. */
const elsewhere = (x: number, y = 0, held = {}) => ({ ...point(x, y, held), fromHere: false });

/** Two windows of 100 pixels wide beside each other: that of the module at 100, a deck at 200. */
let moduleWindow: HTMLElement;
let frame: HTMLIFrameElement;
let deckWindow: HTMLElement;
const deck = { hover: vi.fn(), drop: vi.fn() };

/** What only the browser says of the frame: the button is down in it, and the pointer is over it. */
let isActive: boolean;
let isHovered: boolean;

let drags: PageSongDrags;
let told: HostMessage[];
let removeDeck: () => void;

const asks = (...questions: PageQuestion[]) => {
	for (const question of questions) {
		drags.take({ id: 7, ...question }, (message) => told.push(message));
	}
};

/** The page has coordinates of its own, so the deck is at 100 to 200 for it. */
const starts = (at = point(10)): PageQuestion[] => [
	{ kind: 'pressSongs' },
	{ kind: 'dragSongs', songIds: [SONG], at }
];

/** The user drags to the deck, still with the button down. */
async function dragsToDeck() {
	asks(...starts());
	isHovered = false;
	asks({ kind: 'moveSongs', at: point(120, 5) });
	await nextFrame();
}

const later = (milliseconds = 0) => vi.advanceTimersByTimeAsync(milliseconds);
const nextFrame = () => later(20);

/** The first the app hears of the pointer again, after the user let go outside of the frame. */
function letsGo(x: number, held: PointerEventInit = {}) {
	isActive = false;
	window.dispatchEvent(new PointerEvent('pointerover', { clientX: x, clientY: 0, ...held }));
}

const refused = { kind: 'refused', id: 7, error: { kind: 'denied' } };

describe('PageSongDrags', () => {
	beforeEach(() => {
		vi.useFakeTimers();
		document.body.innerHTML = '<section><iframe></iframe></section><section></section>';
		[moduleWindow, deckWindow] = document.querySelectorAll('section');
		frame = document.querySelector('iframe')!;
		frame.getBoundingClientRect = () => new DOMRect(100, 0, 100, 100);
		vi.spyOn(frame, 'matches').mockImplementation((selector: string) =>
			selector === ':active' ? isActive : isHovered
		);
		document.elementsFromPoint = (x) => {
			if (x >= 100 && x < 200) return [frame, moduleWindow];
			return x >= 200 && x < 300 ? [deckWindow] : [];
		};
		[isActive, isHovered] = [true, true];
		commands.moduleMayDragSongs.mockReset().mockResolvedValue(null);
		deck.hover.mockReset();
		deck.drop.mockReset();
		removeDeck = addSongTarget({ element: deckWindow, ...deck });
		told = [];
		drags = new PageSongDrags({ windowId: 'window-1', frame: () => frame });
	});

	afterEach(() => {
		drags.end();
		removeDeck();
		document.body.innerHTML = '';
		vi.restoreAllMocks();
		vi.useRealTimers();
	});

	describe('out of a page', () => {
		it('go to the window where the user lets go of them', async () => {
			await dragsToDeck();
			expect(deck.hover).toHaveBeenLastCalledWith(elsewhere(220, 5));

			letsGo(234);
			asks({ kind: 'dropSongs', at: point(130, 5) });
			await later();

			const letGoAt = elsewhere(230, 5);
			expect(deck.hover.mock.calls).toEqual([[elsewhere(220, 5)], [letGoAt], [null]]);
			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], letGoAt);
			expect(commands.moduleMayDragSongs).toHaveBeenCalledExactlyOnceWith('window-1');
			expect(told).toEqual([]);
		});

		it('do so too when the page says it before the app hears of it', async () => {
			await dragsToDeck();
			isActive = false;
			asks({ kind: 'dropSongs', at: point(130) });
			await later(300);
			expect(deck.drop).not.toHaveBeenCalled();

			letsGo(230);
			await later();

			expect(deck.drop).toHaveBeenCalledOnce();
		});

		it.each([
			['shift', { shiftKey: true }],
			['copy', { ctrlKey: true }],
			['copy', { altKey: true }]
		])('have %s only when both the page and the app say so', async (key, held) => {
			const dropsWith = async (said: object, heard: PointerEventInit) => {
				[isActive, isHovered] = [true, true];
				await dragsToDeck();
				letsGo(230, heard);
				asks({ kind: 'dropSongs', at: point(130, 0, said) });
				await later();
				return deck.drop.mock.lastCall;
			};

			expect(await dropsWith({ [key]: true }, held)).toEqual([
				[SONG],
				elsewhere(230, 0, { [key]: true })
			]);
			expect(await dropsWith({ [key]: true }, {})).toEqual([[SONG], elsewhere(230)]);
			expect(await dropsWith({}, held)).toEqual([[SONG], elsewhere(230)]);
		});

		it('change something in the page once they are let go, without which WebKitGTK keeps silent about the pointer', async () => {
			await dragsToDeck();
			const before = document.body.innerHTML;
			const onChange = vi.fn();
			const changes = new MutationObserver(onChange);
			changes.observe(document, { childList: true, attributes: true, subtree: true });
			await nextFrame();
			expect(onChange).not.toHaveBeenCalled();

			isActive = false;
			await nextFrame();

			changes.disconnect();
			expect(onChange).toHaveBeenCalledOnce();
			expect(document.body.innerHTML).toBe(before);
		});

		it('go nowhere when the page says another window than the one where the user let go', async () => {
			await dragsToDeck();
			letsGo(50);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('are refused when the user does not press in the page', async () => {
			isActive = false;
			asks(...starts());
			isActive = true;
			asks({ kind: 'dragSongs', songIds: [SONG], at: point(110) });

			asks({ kind: 'moveSongs', at: point(120) }, { kind: 'dropSongs', at: point(120) });
			letsGo(230);
			await later(1000);

			expect(told).toEqual([refused, refused]);
			expect(deck.hover).not.toHaveBeenCalled();
			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('are over after the user let go, also when the page keeps silent', async () => {
			await dragsToDeck();

			letsGo(230);
			await later(1100);
			expect(deck.hover).toHaveBeenLastCalledWith(null);
			asks({ kind: 'moveSongs', at: point(120) }, { kind: 'dropSongs', at: point(130) });
			await later(1100);

			expect(deck.hover).toHaveBeenCalledTimes(2);
			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('are over when the user let go where the app hears nothing, such as outside of it', async () => {
			await dragsToDeck();

			isActive = false;
			asks({ kind: 'dropSongs', at: point(900) });
			await later(1100);
			letsGo(230);
			await later();

			expect(deck.hover).toHaveBeenLastCalledWith(null);
			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('do not go along with a click, which the page takes for a drag to where the pointer goes next', async () => {
			asks(...starts());
			await nextFrame();
			[isActive, isHovered] = [false, false];
			asks({ kind: 'dropSongs', at: point(130) });
			await nextFrame();

			letsGo(230);
			await later();

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('do not move when the browser only left the frame looking pressed', async () => {
			await dragsToDeck();
			asks({ kind: 'dropSongs', at: point(130) });

			window.dispatchEvent(new PointerEvent('pointerover', { clientX: 230, clientY: 0 }));
			await later();

			expect(isActive).toBe(true);
			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('need a press each', async () => {
			await dragsToDeck();
			letsGo(230);
			asks({ kind: 'dropSongs', at: point(130) });
			isActive = true;
			asks({ kind: 'dragSongs', songIds: [SONG], at: point(110) });
			await later();

			expect(told).toEqual([refused]);
			expect(deck.drop).toHaveBeenCalledOnce();
		});

		it.each([
			['the page cancels them', () => asks({ kind: 'cancelSongs' })],
			['the page goes away', () => drags.end()],
			[
				'the user presses Escape, with the focus in the app',
				() => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
			]
		])('go nowhere once %s', async (_name, cancel) => {
			await dragsToDeck();

			cancel();
			expect(deck.hover).toHaveBeenLastCalledWith(null);
			letsGo(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('are refused, and tell nobody which songs they are, when the module may not read the library', async () => {
			commands.moduleMayDragSongs.mockRejectedValue({ kind: 'denied' });
			vi.spyOn(console, 'warn').mockImplementation(() => {});

			await dragsToDeck();
			letsGo(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(told).toEqual([refused]);
			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('move at most once for each animation frame, however much the page sends', async () => {
			asks(...starts());
			for (let x = 0; x < 1000; x++) asks({ kind: 'moveSongs', at: point(110 + (x % 50)) });
			await nextFrame();

			expect(deck.hover).toHaveBeenCalledExactlyOnceWith(elsewhere(259));
		});
	});

	describe('into a page', () => {
		const dragged = () =>
			told.map((message) => (message.kind === 'songsDragged' ? message.drag : message));

		it('are told in its own coordinates, and which ones at the drop only', async () => {
			asks({ kind: 'takeSongs' });
			await later();
			const drag = new SongDrag(async () => [SONG]);

			drag.move(point(50));
			drag.move(point(130, 8));
			drag.move(point(250));
			drag.move(point(140, 9));
			await drag.drop(point(145, 9, { shift: true }));

			expect(dragged()).toEqual([
				{ kind: 'over', fromHere: false, ...point(30, 8) },
				{ kind: 'left' },
				{ kind: 'over', fromHere: false, ...point(40, 9) },
				{ kind: 'over', fromHere: false, ...point(45, 9, { shift: true }) },
				{ kind: 'left' },
				{ kind: 'dropped', songIds: [SONG], fromHere: false, ...point(45, 9, { shift: true }) }
			]);
		});

		it('come from the page itself too, and then say so', async () => {
			asks({ kind: 'takeSongs' });
			await later();

			asks(...starts());
			await nextFrame();
			asks({ kind: 'dropSongs', at: point(20, 30) });
			await later();

			expect(dragged()).toEqual([
				{ kind: 'over', fromHere: true, ...point(10) },
				{ kind: 'over', fromHere: true, ...point(20, 30) },
				{ kind: 'left' },
				{ kind: 'dropped', songIds: [SONG], fromHere: true, ...point(20, 30) }
			]);
		});

		it('have nothing of the page they come from but the place, the keys and the ids', async () => {
			const toldElsewhere: HostMessage[] = [];
			const otherFrame = document.createElement('iframe');
			deckWindow.append(otherFrame);
			otherFrame.getBoundingClientRect = () => new DOMRect(200, 0, 100, 100);
			removeDeck();
			const other = new PageSongDrags({ windowId: 'window-2', frame: () => otherFrame });
			other.take({ id: 1, kind: 'takeSongs' }, (message) => toldElsewhere.push(message));
			await later();
			const lies = {
				kind: 'dropped',
				songIds: ['00000000000000000000000000000000'],
				fromHere: true
			};

			asks(...starts());
			isHovered = false;
			asks({ kind: 'moveSongs', at: { ...point(120), ...lies } });
			await nextFrame();
			letsGo(230);
			asks({ kind: 'dropSongs', at: { ...point(130), ...lies } });
			await later();
			other.end();

			expect(toldElsewhere.map((message) => 'drag' in message && message.drag)).toEqual([
				{ kind: 'over', fromHere: false, ...point(20) },
				{ kind: 'over', fromHere: false, ...point(30) },
				{ kind: 'left' },
				{ kind: 'dropped', songIds: [SONG], fromHere: false, ...point(30) }
			]);
		});

		it('are refused when the module may not read the library', async () => {
			commands.moduleMayDragSongs.mockRejectedValue({ kind: 'denied' });
			asks({ kind: 'takeSongs' });
			await later();

			await new SongDrag(async () => [SONG]).drop(point(130));

			expect(told).toEqual([refused]);
		});

		it.each([
			['the page stops', () => asks({ kind: 'stopTakingSongs' })],
			['the page is gone', () => drags.end()]
		])('are not told any more once %s, also when it just began', async (_name, stop) => {
			asks({ kind: 'takeSongs' });
			stop();
			await later();
			asks({ kind: 'takeSongs' }, { kind: 'takeSongs' });
			await later();
			stop();

			await new SongDrag(async () => [SONG]).drop(point(130));

			expect(told).toEqual([]);
			expect(commands.moduleMayDragSongs).toHaveBeenCalledOnce();
		});
	});
});
