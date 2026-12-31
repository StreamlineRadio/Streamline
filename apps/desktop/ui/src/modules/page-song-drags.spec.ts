import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SongDrag, addSongTarget } from '../lib/song-drag';
import type { DragInput, LastPress } from '../lib/bindings';
import type { HostMessage, PageQuestion } from '../module-page/port-messages';
import { PageSongDrags } from './page-song-drags';

const { commands } = vi.hoisted(() => ({
	commands: { moduleMayDragSongs: vi.fn(), moduleDragInput: vi.fn() }
}));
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

/** What the system says. It doesn't know the keys under Wayland, and only Windows needs the place. */
let input: DragInput;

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
		document.elementFromPoint = (x, y) => document.elementsFromPoint(x, y)[0] ?? null;
		[isActive, isHovered] = [true, true];
		commands.moduleMayDragSongs.mockReset().mockResolvedValue(null);
		input = { pointer: null, keys: null, lastPress: null };
		commands.moduleDragInput.mockReset().mockImplementation(async () => input);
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

		it.each(['shift', 'copy'])(
			'have %s only when the system says so too, once it knows the keys',
			async (key) => {
				const dropsWith = async (said: object, held: object) => {
					[isActive, isHovered] = [true, true];
					await dragsToDeck();
					input.keys = { shift: false, copy: false, ...held };
					// WebKitGTK keeps saying that a key is held until the next one.
					letsGo(230, { shiftKey: true, ctrlKey: true });
					asks({ kind: 'dropSongs', at: point(130, 0, said) });
					await later();
					return deck.drop.mock.lastCall;
				};

				expect(await dropsWith({ [key]: true }, { [key]: true })).toEqual([
					[SONG],
					elsewhere(230, 0, { [key]: true })
				]);
				expect(await dropsWith({ [key]: true }, {})).toEqual([[SONG], elsewhere(230)]);
				expect(await dropsWith({}, { [key]: true })).toEqual([[SONG], elsewhere(230)]);
			}
		);

		it('have the keys of when the button went up, however late the app hears of the pointer', async () => {
			await dragsToDeck();
			input.keys = { shift: true, copy: false };
			isActive = false;
			await nextFrame();
			input.keys = { shift: false, copy: false };
			asks({ kind: 'dropSongs', at: point(130, 0, { shift: true }) });
			await later(200);

			letsGo(230);
			await later();

			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230, 0, { shift: true }));
			expect(commands.moduleDragInput).toHaveBeenCalledExactlyOnceWith('window-1');
		});

		it('have the keys that the app heard when it can not ask the system', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			await dragsToDeck();
			commands.moduleDragInput.mockRejectedValue({ kind: 'unavailable' });

			letsGo(230, { shiftKey: true });
			asks({ kind: 'dropSongs', at: point(130, 0, { shift: true }) });
			await later();

			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230, 0, { shift: true }));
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

		/** WebKit leaves a frame looking pressed while a list or menu of its page is open, and after it. */
		it.each<[what: string, lastPress: LastPress]>([
			['a list or menu had the mouse since the press', { kind: 'elsewhere' }],
			['the user pressed on the deck', { kind: 'inPage', x: 230, y: 0 }]
		])('go nowhere when the system says that %s', async (_what, lastPress) => {
			input.lastPress = lastPress;
			await dragsToDeck();
			asks({ kind: 'dropSongs', at: point(130) });
			letsGo(230);
			await later(1000);

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('go on when the system says that the user pressed in the page', async () => {
			input.lastPress = { kind: 'inPage', x: 110, y: 0 };
			await dragsToDeck();
			asks({ kind: 'dropSongs', at: point(130) });
			letsGo(230);
			await later();

			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230));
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

	/** The system says where the pointer is, in physical pixels, and whether the button is down. */
	describe('out of a page in WebView2', () => {
		const SCALE = 1.5;
		const holding = (x: number, isCovered = false): DragInput => ({
			pointer: { x: x * SCALE, y: 0, isCovered, isPressed: true },
			keys: null,
			lastPress: null
		});
		const holdsAt = (x: number, isCovered = false) =>
			(input.pointer = holding(x, isCovered).pointer);
		const isUpAt = (x: number) => (input.pointer = { ...holding(x).pointer!, isPressed: false });

		/** The app can hear of the pointer long after it was there. The event says when that was. */
		function hears(type: string, target: EventTarget, init: PointerEventInit = {}, at?: number) {
			const event = new PointerEvent(type, { bubbles: true, ...init });
			Object.defineProperty(event, 'timeStamp', { value: at ?? performance.now() });
			target.dispatchEvent(event);
		}
		const comesOver = (element: Element, buttons = 0) => hears('pointerover', element, { buttons });

		/** The system knows it first, and then the app hears of the pointer. */
		function letsGoOnWindows(x: number) {
			isUpAt(x);
			hears('pointerover', window, { clientX: x });
		}

		async function dragsToDeckOnWindows() {
			holdsAt(110);
			asks(...starts());
			await nextFrame();
			holdsAt(220);
			asks({ kind: 'moveSongs', at: point(120, 5) });
			await nextFrame();
		}

		beforeEach(() => {
			vi.stubGlobal('chrome', { webview: {} });
			vi.stubGlobal('devicePixelRatio', SCALE);
			[isActive, isHovered] = [false, false];
			input = { ...holding(110), keys: { shift: false, copy: false } };
			isUpAt(110);
			comesOver(frame);
		});

		afterEach(() => vi.unstubAllGlobals());

		it('go to the window where the user lets go of them, with the keys of the system', async () => {
			await dragsToDeckOnWindows();
			expect(deck.hover).toHaveBeenLastCalledWith(elsewhere(220, 5));

			input.keys = { shift: true, copy: false };
			await nextFrame();
			letsGoOnWindows(230);
			asks({ kind: 'dropSongs', at: point(130, 5, { shift: true, copy: true }) });
			await later();

			const letGoAt = elsewhere(230, 5, { shift: true });
			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], letGoAt);
			expect(told).toEqual([]);
		});

		it.each(['before', 'after'])(
			'go on when the user is so quick that the app hears of it %s the page says so',
			async (when) => {
				holdsAt(220);
				if (when === 'after') asks(...starts());
				hears('pointerout', frame, { clientX: 220, buttons: 1 });
				hears('pointerover', window, { clientX: 220, buttons: 1 });
				if (when === 'before') asks(...starts());
				await later(2000);

				letsGoOnWindows(230);
				asks({ kind: 'dropSongs', at: point(130) });
				await later();

				expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230));
			}
		);

		it('go on when the app hears only after the press that the pointer came over the page', async () => {
			comesOver(deckWindow);
			await later(100);
			const comesAt = performance.now();
			await later(10);
			holdsAt(110);
			asks(...starts());
			hears('pointerover', frame, {}, comesAt);
			holdsAt(220);
			await later();

			letsGoOnWindows(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230));
		});

		it('wait for the system, which can answer after the page has said it all', async () => {
			const answers: ((said: DragInput) => void)[] = [];
			commands.moduleDragInput.mockImplementation(
				() => new Promise((resolve) => answers.push(resolve))
			);
			asks({ kind: 'takeSongs' }, ...starts(), { kind: 'moveSongs', at: point(15) });
			asks({ kind: 'dropSongs', at: point(20) });
			await nextFrame();
			expect(told).toEqual([]);

			answers[0](holding(110));
			await later();

			expect(told.at(-1)).toEqual({
				kind: 'songsDragged',
				drag: { kind: 'dropped', songIds: [SONG], fromHere: true, ...point(20) }
			});
		});

		it.each([
			['nobody presses', () => isUpAt(110)],
			[
				'the user presses in another window, and goes over this one',
				() => {
					comesOver(deckWindow);
					holdsAt(150);
					comesOver(frame, 1);
				}
			],
			[
				'the user presses in another program, after the pointer left the window',
				() => {
					hears('pointerout', frame);
					holdsAt(150);
				}
			]
		])('are refused when %s', async (_name, prepare) => {
			prepare();
			asks(...starts());
			await nextFrame();
			holdsAt(220);
			await nextFrame();
			letsGoOnWindows(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later(1000);

			expect(told).toEqual([refused]);
			expect(deck.hover).not.toHaveBeenCalled();
			expect(deck.drop).not.toHaveBeenCalled();
		});

		/**
		 * The page says that the user presses in it while the pointer only rests there. Right then the
		 * user goes on, presses elsewhere and lets go over the deck. This is what the app hears of that,
		 * in this order. The answer of the system comes by another way, so it can be anywhere between.
		 */
		const pressesElsewhere: [where: string, hearing: (() => void)[]][] = [
			[
				'on the deck',
				[
					() => hears('pointerover', deckWindow, { clientX: 230 }, 1001),
					() => hears('pointerdown', deckWindow, { clientX: 230, buttons: 1 }, 1002),
					() => hears('pointermove', deckWindow, { clientX: 230 }, 1100)
				]
			],
			[
				'in the page of another module, of which the app hears nothing',
				[
					() => hears('pointerover', deckWindow, { clientX: 230 }, 1001),
					() => hears('pointerover', deckWindow, { clientX: 230 }, 1100)
				]
			],
			[
				'in another program',
				[
					() => hears('pointerout', frame, {}, 1001),
					() => hears('pointerover', deckWindow, { clientX: 230 }, 1100)
				]
			]
		];
		const orders = pressesElsewhere.flatMap(([where, hearing]) =>
			[...hearing.keys(), hearing.length].flatMap((heardBefore) =>
				['still holds it', 'has let go'].map((then) => [where, heardBefore, then, hearing] as const)
			)
		);

		it.each(orders)(
			'never go along with a press %s, with %i of its events before the answer, when the user %s by the next',
			async (_where, heardBefore, then, hearing) => {
				await later(1000 - performance.now());
				let answer!: (said: DragInput) => void;
				commands.moduleDragInput.mockImplementationOnce(
					() => new Promise((resolve) => (answer = resolve))
				);
				holdsAt(230);
				const drops = () => asks({ kind: 'dropSongs', at: point(130) });
				asks(...starts());
				drops();
				for (const [index, hear] of [...hearing, () => {}].entries()) {
					if (index === heardBefore) {
						await later(3);
						answer(holding(230));
						await later();
						if (then === 'has let go') {
							isUpAt(230);
							await later(100);
						}
					}
					if (index === hearing.length - 1) isUpAt(230);
					hear();
					drops();
					await nextFrame();
				}
				await later(1000);

				expect(deck.drop).not.toHaveBeenCalled();
			}
		);

		it('go along when the user lets go right after the system said that the button is down', async () => {
			await dragsToDeckOnWindows();
			let answer!: (said: DragInput) => void;
			commands.moduleDragInput.mockImplementationOnce(
				() => new Promise((resolve) => (answer = resolve))
			);
			await nextFrame();
			const letGoAt = performance.now() + 1;
			await later(5);
			answer(holding(230));
			await later();
			isUpAt(230);
			hears('pointerover', window, { clientX: 230 }, letGoAt);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230));
		});

		/** What the page of a module says when the user presses or lets go in it. */
		const says = (of: HTMLIFrameElement, event: 'pressed' | 'letGo') =>
			window.dispatchEvent(
				new MessageEvent('message', {
					source: of.contentWindow,
					data: { moduleId: 'com.alice.jingles', event }
				})
			);
		let otherFrame: HTMLIFrameElement;

		beforeEach(() => {
			otherFrame = document.createElement('iframe');
			document.body.append(otherFrame);
			const { elementsFromPoint } = document;
			document.elementsFromPoint = (x, y) =>
				x >= 300 && x < 400 ? [otherFrame] : elementsFromPoint(x, y);
		});

		describe('while the page of another module says all the time that the user does something in it', () => {
			const keepsSaying = (event: 'pressed' | 'letGo') => {
				const saying = setInterval(() => says(otherFrame, event), 1);
				return () => clearInterval(saying);
			};

			it.each([
				['pressed', 220],
				['letGo', 220],
				['pressed', 350],
				['letGo', 350]
			] as const)('go on when it is %s, with the pointer at %i on the way', async (event, x) => {
				const stop = keepsSaying(event);
				await later(100);
				await dragsToDeckOnWindows();
				holdsAt(x);
				await later(500);
				holdsAt(230);
				await later(100);
				letsGoOnWindows(230);
				asks({ kind: 'dropSongs', at: point(130) });
				await later(100);
				stop();

				expect(told).toEqual([]);
				expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230));
			});

			it('go on the next time too, after one that went over it and ended in the page', async () => {
				const other = new PageSongDrags({ windowId: 'window-2', frame: () => otherFrame });
				await dragsToDeckOnWindows();
				holdsAt(350);
				other.hear('pressed');
				await nextFrame();
				isUpAt(110);
				drags.hear('letGo');
				await later(50);
				await dragsToDeckOnWindows();

				expect(told).toEqual([]);
			});

			/** The app doesn't know then whether the user let go in between and pressed there. */
			it.each([
				['go nowhere', 'is over that one', false, 0],
				['go on', 'is in a list that hangs over that one', true, 1]
			])(
				'%s when the app hung, and the pointer %s now',
				async (_what, _where, isCovered, drops) => {
					holdsAt(110);
					asks(...starts());
					await nextFrame();
					let answer!: (said: DragInput) => void;
					commands.moduleDragInput.mockImplementationOnce(
						() => new Promise((resolve) => (answer = resolve))
					);
					await later(400);
					says(otherFrame, 'pressed');
					answer(holding(350, isCovered));
					await later();
					holdsAt(230);
					await nextFrame();
					letsGoOnWindows(230);
					asks({ kind: 'dropSongs', at: point(130) });
					await later();

					expect(deck.drop).toHaveBeenCalledTimes(drops);
				}
			);
		});

		/**
		 * A context menu of the page has the mouse, and so has the page itself while it scrolls along
		 * with the pointer after a click with the middle button. The app doesn't hear that the pointer
		 * goes on then, until the user presses elsewhere or lets go there.
		 */
		describe('while the page has the mouse without a press', () => {
			const pressesAfterwards: [what: string, at: number, hearing: () => void][] = [
				['presses on the deck', 230, () => hears('pointerdown', deckWindow, { buttons: 1 })],
				[
					'comes over the deck with the button down, and presses there',
					230,
					() => {
						comesOver(deckWindow, 1);
						hears('pointerdown', deckWindow, { buttons: 1 });
					}
				],
				['presses in another module', 350, () => says(otherFrame, 'pressed')],
				[
					'comes over another module with the button down, and presses there',
					350,
					() => {
						comesOver(otherFrame, 1);
						says(otherFrame, 'pressed');
					}
				]
			];

			it.each(pressesAfterwards)('are refused when the user %s', async (_what, at, hear) => {
				await later(500);
				holdsAt(at);
				hear();
				asks(...starts());
				await nextFrame();
				asks({ kind: 'dropSongs', at: point(130) });
				letsGoOnWindows(230);
				await later(1000);

				expect(told).toEqual([refused]);
				expect(deck.drop).not.toHaveBeenCalled();
			});

			it.each(pressesAfterwards)(
				'go nowhere when the app hears only after the system that the user %s',
				async (_what, at, hear) => {
					await later(500);
					holdsAt(at);
					asks(...starts());
					await nextFrame();
					hear();
					asks({ kind: 'dropSongs', at: point(130) });
					letsGoOnWindows(230);
					await later(1000);

					expect(deck.drop).not.toHaveBeenCalled();
				}
			);

			it('are refused when the user went on to the deck after a press in another module', async () => {
				const other = new PageSongDrags({ windowId: 'window-2', frame: () => otherFrame });
				await later(500);
				holdsAt(350);
				says(otherFrame, 'pressed');
				other.hear('pressed');
				await nextFrame();
				holdsAt(230);
				asks(...starts());
				await nextFrame();

				expect(told).toEqual([refused]);
			});

			it.each([
				['the deck', () => hears('pointerup', deckWindow, { clientX: 230 })],
				['another module', () => says(otherFrame, 'letGo')]
			])('go nowhere when only the letting go is heard, by %s', async (_where, hear) => {
				await later(500);
				holdsAt(230);
				asks(...starts());
				await nextFrame();
				asks({ kind: 'dropSongs', at: point(130) });
				letsGoOnWindows(230);
				hear();
				await later(1000);

				expect(deck.drop).not.toHaveBeenCalled();
			});
		});

		it('go on when another module says late that the user let go of a drag from there to here', async () => {
			says(otherFrame, 'letGo');
			await dragsToDeckOnWindows();
			letsGoOnWindows(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230));
		});

		it('go on when the page itself says that the user presses in it', async () => {
			holdsAt(110);
			says(frame, 'pressed');
			asks(...starts());
			says(frame, 'pressed');
			await nextFrame();
			holdsAt(220);
			await nextFrame();
			says(frame, 'letGo');
			letsGoOnWindows(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(deck.drop).toHaveBeenCalledExactlyOnceWith([SONG], elsewhere(230));
		});

		it('are refused when the system can not be asked', async () => {
			vi.spyOn(console, 'warn').mockImplementation(() => {});
			commands.moduleDragInput.mockRejectedValue({ kind: 'denied' });
			asks(...starts());
			await nextFrame();

			expect(told).toEqual([refused]);
		});

		it('do not go along with a click, also when the user presses elsewhere next', async () => {
			holdsAt(110);
			asks(...starts());
			await nextFrame();
			letsGoOnWindows(230);
			holdsAt(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await nextFrame();
			letsGoOnWindows(230);
			await later();

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('go nowhere when the user lets go in an open list of the page, which hangs over the deck', async () => {
			holdsAt(110);
			asks(...starts());
			await nextFrame();
			holdsAt(220, true);
			asks({ kind: 'moveSongs', at: point(120) });
			await nextFrame();
			asks({ kind: 'dropSongs', at: point(130) });
			letsGoOnWindows(230);
			await later(1000);

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('do not go along with a click of which the app only sees the press after it', async () => {
			holdsAt(110);
			asks(...starts());
			await nextFrame();
			// The page of the app hung in between, and only hears of it now.
			holdsAt(230);
			hears('pointerdown', window, { clientX: 230, buttons: 1 });
			await nextFrame();
			asks({ kind: 'dropSongs', at: point(130) });
			letsGoOnWindows(230);
			await later();

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('do not go along with a click when the answer about the next press comes before all the app hears of it', async () => {
			holdsAt(110);
			asks(...starts());
			await nextFrame();
			// The page of the app hung in between, so it missed that the button was up.
			const goesOnAt = performance.now();
			holdsAt(230);
			await later(100);
			hears('pointerover', deckWindow, { clientX: 230 }, goesOnAt);
			asks({ kind: 'dropSongs', at: point(130) });
			await later(1000);

			expect(deck.drop).not.toHaveBeenCalled();
		});

		/** The user clicks in the page, goes on and presses at `x`, all during one question. */
		async function pressesDuringTheQuestion(x: number) {
			holdsAt(110);
			asks(...starts());
			await nextFrame();
			let answer!: (said: DragInput) => void;
			commands.moduleDragInput.mockImplementationOnce(
				() => new Promise((resolve) => (answer = resolve))
			);
			await nextFrame();
			const goesOnAt = performance.now();
			await later(100);
			holdsAt(x);
			answer(input);
			await later();
			asks({ kind: 'dropSongs', at: point(130) });
			hears('pointerover', deckWindow, { clientX: 230 }, goesOnAt);
		}

		it('do not go along with a click when the user presses elsewhere before the system answers', async () => {
			await pressesDuringTheQuestion(230);
			await later(200);
			letsGoOnWindows(230);
			await later(1000);

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it.each([
			['on the deck', 230, () => hears('pointerdown', deckWindow, { clientX: 230, buttons: 1 })],
			['in another module', 350, () => says(otherFrame, 'pressed')]
		])(
			'do not go along with a click when the user also lets go elsewhere before the app hears of the press %s',
			async (_where, x, hear) => {
				await pressesDuringTheQuestion(x);
				isUpAt(x);
				hear();
				await later(1000);

				expect(deck.drop).not.toHaveBeenCalled();
			}
		);

		it('do not go along with a click elsewhere when the answer about it comes once the pointer is over the page', async () => {
			let answer!: (said: DragInput) => void;
			commands.moduleDragInput.mockImplementationOnce(
				() => new Promise((resolve) => (answer = resolve))
			);
			comesOver(deckWindow);
			asks(...starts());
			// The page of the app hung in between, so all of this comes in one animation frame.
			hears('pointerover', frame, {}, performance.now() + 100);
			answer(holding(230));
			await later(100);
			hears('pointerover', deckWindow, { clientX: 230 });
			holdsAt(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later(100);
			letsGoOnWindows(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later(1000);

			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('do not go on with an answer that comes after the drag is over', async () => {
			await dragsToDeckOnWindows();
			let answer!: (said: DragInput) => void;
			commands.moduleDragInput.mockImplementation(
				() => new Promise((resolve) => (answer = resolve))
			);
			await nextFrame();
			asks({ kind: 'cancelSongs' });
			answer(holding(230));
			await nextFrame();
			letsGoOnWindows(230);
			asks({ kind: 'dropSongs', at: point(130) });
			await later();

			expect(deck.hover).toHaveBeenLastCalledWith(null);
			expect(deck.drop).not.toHaveBeenCalled();
		});

		it('ask the system once for each animation frame, however much the page sends, and no longer than the press', async () => {
			holdsAt(110);
			for (let press = 0; press < 100; press++) asks({ kind: 'pressSongs' });
			expect(commands.moduleDragInput).toHaveBeenCalledOnce();
			await later(16 * 10);
			const asked = commands.moduleDragInput.mock.calls.length;
			expect(asked).toBeGreaterThan(5);
			expect(asked).toBeLessThanOrEqual(11);

			isUpAt(110);
			await nextFrame();
			commands.moduleDragInput.mockClear();
			await later(2000);
			expect(commands.moduleDragInput).not.toHaveBeenCalled();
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
