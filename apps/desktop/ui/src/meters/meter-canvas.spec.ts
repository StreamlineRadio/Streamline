import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MeterPlace } from '../module-page/port-messages';
import type { Rect } from '../windows/geometry';
import {
	fakeAnimationFrames,
	fakeCanvasContext,
	putAt,
	type Box,
	type FakeContext
} from './fake-canvas';
import type { Level } from './levels';
import { MeterCanvas, type CanvasMeter, type MeterHoles } from './meter-canvas';

const WINDOW = 'window background';
const loud: Level = { peak: [0.5, 0.5], rms: [0.5, 0.5] };
const louder: Level = { peak: [0.9, 0.9], rms: [0.9, 0.9] };

const at = (x: number, y: number, width: number, height: number): Rect => ({ x, y, width, height });
const allOf = (box: Rect): MeterPlace => ({ box, shown: box });

describe('MeterCanvas', () => {
	let context: FakeContext;
	let nextFrame: (now: number) => number;
	let canvas: HTMLCanvasElement;
	let meters: MeterCanvas;
	let holes: MeterHoles;
	const onHoles = vi.fn((next: MeterHoles) => (holes = next));
	let detach: () => void;

	/** A window of a module in the workspace, with a title bar of 30 and no border. */
	function addWindow(windowId: string, rect: Rect, zIndex = 1) {
		const moduleWindow = document.createElement('section');
		const frame = document.createElement('iframe');
		moduleWindow.dataset.windowId = windowId;
		moduleWindow.style.zIndex = String(zIndex);
		moduleWindow.append(frame);
		document.body.append(moduleWindow);
		const moveTo = ({ x, y, width, height }: Rect) => {
			putAt(moduleWindow, x, y + 100, width, height);
			putAt(frame, x, y + 130, width, height - 30);
		};
		moveTo(rect);
		return { moduleWindow, frame, moveTo };
	}

	const meterIn = (frame: HTMLIFrameElement, place: MeterPlace, level = loud): CanvasMeter => ({
		frame,
		place,
		level
	});
	/** Where on the workspace the canvas is, and its size there. */
	const canvasBox = () =>
		[canvas.style.left, canvas.style.top, canvas.style.width, canvas.style.height].map(parseFloat);
	const inWorkspace = ([x, y, width, height]: Box): Box => {
		const [left, top] = canvasBox();
		return [x + left, y + top, width, height];
	};
	/** Where the background of a meter was drawn, in the order of drawing. */
	const drawn = () => context.filledWith(WINDOW).map(({ box }) => inWorkspace(box));

	beforeEach(() => {
		context = fakeCanvasContext();
		nextFrame = fakeAnimationFrames();
		document.documentElement.style.setProperty('--color-primary-900', WINDOW);
		holes = new Map();
		onHoles.mockClear();
		meters = new MeterCanvas(onHoles);
		canvas = document.createElement('canvas');
		// Below the menu bar of the app.
		putAt(document.body, 0, 100, 800, 600);
		document.body.append(canvas);
		detach = meters.attach(canvas);
	});

	afterEach(() => {
		detach();
		document.body.replaceChildren();
		document.documentElement.removeAttribute('style');
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
	});

	it('asks for no animation frame without meters', () => {
		meters.layOut();
		meters.drawLevels();

		expect(nextFrame(0)).toBe(0);
	});

	it('draws a meter at its place in the window, where that window gets a hole', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(10, 20, 12, 80))));
		nextFrame(0);

		expect(drawn()).toEqual([[60, 90, 12, 80]]);
		expect([...holes]).toEqual([['jingles', [at(10, 50, 12, 80)]]]);
		expect(canvasBox()).toEqual([0, 64, 128, 128]);
		expect([canvas.width, canvas.height]).toEqual([128, 128]);
	});

	it('draws nothing for a change that nobody can see', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		const meter = meterIn(frame, allOf(at(10, 20, 12, 80)));
		meters.add(meter);
		nextFrame(0);
		context.forget();

		meter.level = { peak: [0.5, 0.5], rms: [0.501, 0.501] };
		meters.drawLevels();
		nextFrame(40);
		expect(drawn()).toEqual([]);

		meter.level = { peak: [0.5, 0.5], rms: [0.51, 0.51] };
		meters.drawLevels();
		nextFrame(80);
		expect(drawn()).toHaveLength(1);
	});

	it('draws at most 30 times a second, and only the meters that changed', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		const first = meterIn(frame, allOf(at(10, 20, 12, 80)));
		meters.add(first);
		meters.add(meterIn(frame, allOf(at(40, 20, 12, 80))));
		nextFrame(1000);
		expect(drawn()).toHaveLength(2);
		context.forget();

		first.level = louder;
		meters.drawLevels();
		meters.drawLevels();
		expect(nextFrame(1016)).toBe(1);
		expect(drawn()).toEqual([]);
		nextFrame(1033);
		expect(drawn()).toEqual([[60, 90, 12, 80]]);
		context.forget();

		meters.drawLevels();
		nextFrame(1066);
		expect(drawn()).toEqual([]);
		expect(nextFrame(1100)).toBe(0);
	});

	it('goes on by itself until the markers have fallen, and then stops', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		const meter = meterIn(frame, allOf(at(10, 20, 12, 80)));
		meters.add(meter);
		nextFrame(0);
		meter.level = { peak: [0, 0], rms: [0, 0] };
		meters.drawLevels();

		let now = 0;
		while (nextFrame((now += 40)) > 0) context.forget();

		// Two seconds of holding, and then from -6 to -60 dB.
		expect(now).toBeGreaterThan(7000);
		expect(now).toBeLessThan(8000);
	});

	it('follows a window at once, and cleans up where the meter was', () => {
		const { frame, moveTo } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(10, 20, 12, 80))));
		nextFrame(0);
		context.forget();

		moveTo(at(50, 50, 300, 200));
		meters.layOut();
		nextFrame(5);

		expect(context.cleared.map(inWorkspace)).toEqual([[60, 90, 12, 80]]);
		expect(drawn()).toEqual([[60, 100, 12, 80]]);
		expect(onHoles, 'the hole moves along with the window').toHaveBeenCalledOnce();
	});

	it('follows a page that moves its meters all the time at 30 times a second at most', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		const meter = meterIn(frame, allOf(at(10, 20, 12, 80)));
		meters.add(meter);
		nextFrame(0);
		context.forget();

		for (let frameNumber = 1; frameNumber <= 60; frameNumber++) {
			meter.place = allOf(at(10 + frameNumber, 20, 12, 80));
			meters.moveMeters();
			nextFrame((frameNumber * 1000) / 60);
		}

		expect(drawn()).toHaveLength(30);
		expect(drawn().at(-1)).toEqual([120, 90, 12, 80]);
	});

	it('follows a page that shows and hides a meter all the time at 30 times a second at most', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(10, 20, 12, 80))));
		nextFrame(0);
		const other = meterIn(frame, allOf(at(40, 20, 12, 80)));
		const clear = vi.spyOn(context, 'clearRect');
		let drawnFrames = 0;

		for (let frameNumber = 1; frameNumber <= 60; frameNumber++) {
			meters.add(other)();
			clear.mockClear();
			nextFrame((frameNumber * 1000) / 60);
			if (clear.mock.calls.length > 0) drawnFrames++;
		}

		expect(drawnFrames).toBe(30);
	});

	it('never draws outside of the page of a module', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(-20, -10, 40, 100))));
		meters.add(meterIn(frame, allOf(at(290, 160, 400, 400))));
		meters.add(meterIn(frame, allOf(at(0, 2000, 10, 10))));
		nextFrame(0);

		expect(drawn()).toEqual([
			[50, 70, 20, 90],
			[340, 230, 10, 10]
		]);
	});

	it('shows only the part of a meter that the page shows, in whole pixels', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		const place = { box: at(10.5, 20.25, 11, 80), shown: at(10.5, 60.25, 11, 40) };
		meters.add(meterIn(frame, place));
		nextFrame(0);

		expect(drawn()).toEqual([[60, 130, 12, 41]]);
	});

	it('draws no more pixels than the page has, however many meters lie on each other', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		for (let i = 0; i < 32; i++) meters.add(meterIn(frame, allOf(at(0, 0, 300, 170))));
		nextFrame(0);

		expect(drawn()).toHaveLength(1);
	});

	it('makes one hole where two meters are over each other', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(10, 20, 12, 80))));
		meters.add(meterIn(frame, allOf(at(10, 60, 12, 80))));
		meters.add(meterIn(frame, allOf(at(12, 30, 5, 5))));
		nextFrame(0);

		expect(holes.get('jingles')).toEqual([at(10, 50, 12, 80), at(10, 130, 12, 40)]);
	});

	it('goes on with the other meters after one that it cannot draw', () => {
		const warn = vi.spyOn(console, 'warn').mockReturnValue();
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		const box = at(0, 1.7e308, 10, 1.7e308);
		meters.add(meterIn(frame, { box, shown: at(10, 20, 12, 80) }));
		meters.add(meterIn(frame, allOf(at(40, 20, 12, 80))));
		nextFrame(0);

		expect(drawn()).toContainEqual([90, 90, 12, 80]);
		expect(context.saves).toBe(0);
		expect(warn).toHaveBeenCalledOnce();
	});

	it('draws the meters of the window in front last, also when only one behind it changed', () => {
		const front = addWindow('front', at(50, 40, 300, 200), 2);
		const back = addWindow('back', at(50, 40, 300, 200), 1);
		meters.add(meterIn(front.frame, allOf(at(20, 20, 12, 80))));
		const behind = meterIn(back.frame, allOf(at(10, 20, 12, 80)));
		meters.add(behind);
		nextFrame(0);
		const both = [
			[60, 90, 12, 80],
			[70, 90, 12, 80]
		];
		expect(drawn()).toEqual(both);
		context.forget();

		behind.level = louder;
		meters.drawLevels();
		nextFrame(40);
		expect(drawn()).toEqual(both);
	});

	it('draws nothing for a frame that does not show', () => {
		const { frame, moduleWindow } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(10, 20, 12, 80))));
		meters.add(meterIn(frame, { box: at(40, 20, 12, 80), shown: null }));
		moduleWindow.style.visibility = 'hidden';
		nextFrame(0);
		expect(drawn()).toEqual([]);
		expect(holes.size).toBe(0);

		moduleWindow.style.visibility = '';
		meters.layOut();
		nextFrame(40);
		expect(drawn()).toEqual([[60, 90, 12, 80]]);
	});

	it('leaves nothing behind of a meter that goes', () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		const takeOff = meters.add(meterIn(frame, allOf(at(10, 20, 12, 80))));
		nextFrame(0);
		context.forget();

		takeOff();
		takeOff();
		nextFrame(40);

		expect([canvas.width, canvas.height]).toEqual([0, 0]);
		expect(drawn()).toEqual([]);
		expect(holes.size).toBe(0);
		expect(nextFrame(80)).toBe(0);
	});

	it('draws in the pixels of the display, and again when those change', () => {
		vi.stubGlobal('devicePixelRatio', 1.5);
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(11, 20, 13, 80))));
		nextFrame(0);
		expect([canvas.width, canvas.height]).toEqual([192, 192]);
		expect(context.filledWith(WINDOW)[0].box).toEqual([91, 39, 20, 120]);
		context.forget();

		vi.stubGlobal('devicePixelRatio', 1);
		window.dispatchEvent(new Event('resize'));
		nextFrame(5);
		expect([canvas.width, canvas.height]).toEqual([128, 128]);
		expect(drawn()).toEqual([[61, 90, 13, 80]]);
	});

	it('takes the colours of another theme', async () => {
		const { frame } = addWindow('jingles', at(50, 40, 300, 200));
		meters.add(meterIn(frame, allOf(at(10, 20, 12, 80))));
		nextFrame(0);

		document.documentElement.style.setProperty('--color-primary-900', 'white');
		await vi.waitFor(() => expect(nextFrame(40)).toBe(1));

		expect(context.filledWith('white')).toHaveLength(1);
	});
});
