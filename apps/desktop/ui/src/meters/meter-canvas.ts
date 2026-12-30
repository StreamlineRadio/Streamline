import { PeakHold, type ChannelPicture } from '@streamline/components/internal';
import { getContext, setContext } from 'svelte';
import { on } from 'svelte/events';
import { onThemeChange, readTheme, type Theme } from '../lib/theme';
import type { MeterPlace } from '../module-page/port-messages';
import type { Rect } from '../windows/geometry';
import { drawMeter } from './draw-meter';
import { areaOf, boxAround, intersection, movedBy, outwards, overlaps, without } from './holes';
import type { Level } from './levels';

/** 30 times a second at most. A display is never exactly on time, so a bit less than that. */
const DRAW_INTERVAL = 1000 / 30 - 2;
/** The canvas only gets another size when a meter goes past this many pixels. */
const CANVAS_GRID = 64;
/** Less than a pixel, in a meter of 600 high. */
const VISIBLE_DB = 0.1;

export interface CanvasMeter {
	/** The one of the page that the meter is in. */
	frame: HTMLIFrameElement;
	/** In that page. */
	place: MeterPlace;
	level: Level;
}

/**
 * Where a window has to let the canvas through: by the id of the window, from its corner. The
 * windows below it have to do the same.
 */
export type MeterHoles = ReadonlyMap<string, readonly Rect[]>;

/** A meter as it is on the canvas now. */
interface Placed {
	meter: CanvasMeter;
	/** All of the meter, and the whole pixels of it that show. In CSS pixels, as all of these. */
	box: Rect;
	shown: Rect;
	picture?: ChannelPicture[];
}

/** The frame of a module that shows, and the window around it. */
interface PlacedFrame {
	frameRect: Rect;
	/** The part of it that is in the workspace, or in the window of the system. */
	visible: Rect;
	windowId: string;
	windowRect: Rect;
	zIndex: number;
	/** Meters over each other would cost more than the frame has pixels. */
	areaLeft: number;
}

/**
 * The one canvas of a window of the system, with the meters of all modules in it (ADR 0004). It is
 * behind the windows of the modules, and each window has a hole in its background where a meter is.
 * So what a module shows in its page is in front of its meters, and what the app shows as well.
 *
 * It is no larger than the box around the meters, because the webview copies all of it for every
 * frame. Its parent is what the meters can be in, and where all places count from.
 */
export class MeterCanvas {
	readonly #onHoles: ((holes: MeterHoles) => void) | undefined;
	#holes: MeterHoles = new Map();
	#canvas: HTMLCanvasElement | undefined;
	#theme: Theme = {};
	readonly #meters = new Map<CanvasMeter, [PeakHold, PeakHold]>();
	/** From the back to the front. */
	#placed: Placed[] = [];
	#canvasBox: Rect = { x: 0, y: 0, width: 0, height: 0 };
	#scale = 1;
	#isLaidOut = false;
	/** The next frame draws, also when that is sooner than 30 times a second. */
	#cannotWait = false;
	#drawnAt = -Infinity;
	#animationFrameId = 0;

	/** `onHoles` hears it when a window needs other holes. A window that popped out needs none. */
	constructor(onHoles?: (holes: MeterHoles) => void) {
		this.#onHoles = onHoles;
	}

	readonly attach = (canvas: HTMLCanvasElement) => {
		this.#canvas = canvas;
		this.#theme = readTheme();
		const stopTheme = onThemeChange((theme) => {
			this.#theme = theme;
			this.layOut();
		});
		// Also when the scale of the display changes.
		const stopResizes = on(window, 'resize', () => this.layOut());
		return () => {
			stopTheme();
			stopResizes();
			cancelAnimationFrame(this.#animationFrameId);
			this.#canvas = undefined;
		};
	};

	/** Returns the function that takes it off again. */
	add(meter: CanvasMeter): () => void {
		this.#meters.set(meter, [new PeakHold(), new PeakHold()]);
		this.moveMeters();
		return () => {
			if (this.#meters.delete(meter)) this.moveMeters();
		};
	}

	/**
	 * A window came, went, moved or changed its size. The next frame shows it, or the meter would
	 * trail behind the window that the user drags.
	 */
	layOut() {
		this.#cannotWait = true;
		this.moveMeters();
	}

	/** Meters came, went or moved in the page that they are in, which can do that all the time. */
	moveMeters() {
		if (this.#meters.size === 0 && this.#placed.length === 0) return;
		this.#isLaidOut = false;
		this.#drawSoon();
	}

	/** The level of a meter changed. */
	drawLevels() {
		if (this.#placed.length > 0) this.#drawSoon();
	}

	#drawSoon() {
		this.#animationFrameId ||= requestAnimationFrame((now) => {
			this.#animationFrameId = 0;
			if (!this.#cannotWait && now - this.#drawnAt < DRAW_INTERVAL) return this.#drawSoon();
			const context = this.#canvas?.getContext('2d');
			if (this.#canvas && context) this.#draw(this.#canvas, context, now);
		});
	}

	#draw(canvas: HTMLCanvasElement, context: CanvasRenderingContext2D, now: number) {
		if (!this.#isLaidOut || this.#scale !== devicePixelRatio) {
			for (const { shown } of this.#placed) context.clearRect(...this.#onDevice(shown));
			this.#place(canvas.parentElement!.getBoundingClientRect());
			this.#fit(canvas);
			this.#isLaidOut = true;
		}

		// Never all of the canvas: the webview paints again what is drawn on, and what is around it.
		const drawn: Rect[] = [];
		let isMoving = false;
		for (const placed of this.#placed) {
			const { meter, shown } = placed;
			const holds = this.#meters.get(meter)!;
			const picture = holds.map((hold, channel) =>
				hold.next(now, meter.level.rms[channel], meter.level.peak[channel])
			);
			isMoving ||= picture.some(({ barDb, heldDb, isClipping }) => heldDb > barDb || isClipping);
			const isSame =
				isSamePicture(picture, placed.picture) && !drawn.some((other) => overlaps(other, shown));
			if (isSame) continue;
			placed.picture = picture;
			drawn.push(shown);
			context.fillStyle = this.#theme['--color-primary-900'] ?? '';
			context.fillRect(...this.#onDevice(shown));
			context.save();
			context.scale(this.#scale, this.#scale);
			context.translate(-this.#canvasBox.x, -this.#canvasBox.y);
			try {
				drawMeter(context, placed, picture, this.#theme);
			} catch (err) {
				console.warn('cannot draw a meter', err);
			} finally {
				context.restore();
			}
		}
		this.#drawnAt = now;
		this.#cannotWait = false;
		if (isMoving) this.#drawSoon();
	}

	/** Where every meter is, and where the windows get their holes. */
	#place(areaRect: DOMRect) {
		const frames = new Map<HTMLIFrameElement, PlacedFrame | undefined>();
		const placed: (Placed & { zIndex: number })[] = [];
		const holes = new Map<string, Rect[]>();
		for (const meter of this.#meters.keys()) {
			const { frame, place } = meter;
			if (!frames.has(frame)) frames.set(frame, placeFrame(frame, areaRect));
			const placedFrame = frames.get(frame);
			if (!placedFrame || !place.shown) continue;
			const { frameRect, visible, windowId, windowRect, zIndex } = placedFrame;
			const inArea = (rect: Rect) => movedBy(rect, frameRect.x, frameRect.y);
			const shown = intersection(outwards(inArea(place.shown)), visible);
			const area = areaOf(shown);
			if (area === 0 || area > placedFrame.areaLeft) continue;
			placedFrame.areaLeft -= area;
			placed.push({ meter, box: inArea(place.box), shown, zIndex });
			const hole = movedBy(shown, -windowRect.x, -windowRect.y);
			const others = holes.get(windowId) ?? [];
			holes.set(windowId, [...others, ...without(hole, others)]);
		}
		this.#placed = placed.sort((first, second) => first.zIndex - second.zIndex);
		if (JSON.stringify([...holes]) === JSON.stringify([...this.#holes])) return;
		this.#holes = holes;
		this.#onHoles?.(holes);
	}

	/** Keeps the canvas around the meters, and no larger. */
	#fit(canvas: HTMLCanvasElement) {
		const canvasBox = boxAround(
			this.#placed.map(({ shown }) => shown),
			CANVAS_GRID
		);
		if (
			this.#scale === devicePixelRatio &&
			JSON.stringify(canvasBox) === JSON.stringify(this.#canvasBox)
		) {
			return;
		}
		this.#canvasBox = canvasBox;
		this.#scale = devicePixelRatio;
		const { x, y, width, height } = canvasBox;
		// This also makes it empty.
		canvas.width = Math.round(width * this.#scale);
		canvas.height = Math.round(height * this.#scale);
		Object.assign(canvas.style, {
			left: `${x}px`,
			top: `${y}px`,
			width: `${width}px`,
			height: `${height}px`
		});
	}

	/** In the pixels of the canvas, whole ones, so a meter leaves nothing behind when it goes. */
	#onDevice({ x, y, width, height }: Rect): [number, number, number, number] {
		const pixels = outwards({
			x: (x - this.#canvasBox.x) * this.#scale,
			y: (y - this.#canvasBox.y) * this.#scale,
			width: width * this.#scale,
			height: height * this.#scale
		});
		return [pixels.x, pixels.y, pixels.width, pixels.height];
	}
}

/** Nothing for a frame that doesn't show, such as that of a module which still loads. */
function placeFrame(frame: HTMLIFrameElement, areaRect: DOMRect): PlacedFrame | undefined {
	const moduleWindow = frame.closest<HTMLElement>('[data-window-id]');
	if (!moduleWindow || getComputedStyle(frame).visibility !== 'visible') return undefined;
	const inArea = (element: Element): Rect => {
		const { x, y, width, height } = element.getBoundingClientRect();
		return { x: x - areaRect.x, y: y - areaRect.y, width, height };
	};
	const frameRect = inArea(frame);
	const { width, height } = areaRect;
	const visible = intersection(frameRect, { x: 0, y: 0, width, height });
	return {
		frameRect,
		visible,
		windowId: moduleWindow.dataset.windowId!,
		windowRect: inArea(moduleWindow),
		zIndex: Number(getComputedStyle(moduleWindow).zIndex) || 0,
		areaLeft: areaOf(visible)
	};
}

const isSamePicture = (picture: ChannelPicture[], drawn: ChannelPicture[] | undefined) =>
	picture.every(
		({ barDb, heldDb, isClipping }, channel) =>
			drawn !== undefined &&
			Math.abs(barDb - drawn[channel].barDb) < VISIBLE_DB &&
			Math.abs(heldDb - drawn[channel].heldDb) < VISIBLE_DB &&
			isClipping === drawn[channel].isClipping
	);

export const METER_CANVAS = Symbol('meter canvas');

/** From here down, the meters of modules go on this canvas. */
export const setMeterCanvas = (meterCanvas: MeterCanvas) => setContext(METER_CANVAS, meterCanvas);

export const getMeterCanvas = () => getContext<MeterCanvas>(METER_CANVAS);
