import type { StateSource } from '@streamline/components';
import type { CommandError, StoreUpdate } from '../lib/bindings';
import { readLevel, SILENCE, type Level } from '../meters/levels';
import type { CanvasMeter, MeterCanvas } from '../meters/meter-canvas';
import type { HostMessage, PageRequest } from '../module-page/port-messages';

/** In one window of a module. */
const MOST_METERS = 32;

interface MeterHost {
	meterCanvas: MeterCanvas;
	/** Of the page. */
	frame: () => HTMLIFrameElement | undefined;
	/**
	 * Follows an interface as the module itself would, so only when it may read that. Returns the
	 * function that stops it.
	 */
	follow: (
		interfaceName: string,
		onUpdate: (update: StoreUpdate) => void,
		onRefused: (error: CommandError) => void
	) => () => void;
}

interface PageMeter {
	source: StateSource;
	onCanvas: CanvasMeter;
	refuse: (error: CommandError) => void;
	takeOff?: () => void;
}

/** The instances with one interface that meters show. */
interface Followed {
	/** By instance, once the host has said that the module may read them. */
	levels?: Map<string, Level>;
	stop: () => void;
}

/**
 * The meters of the page of a module. The page only says where they are and whose level they show.
 * It never gets to the canvas, and `MeterCanvas` keeps them inside of its window.
 */
export class PageMeters {
	readonly #host: MeterHost;
	/** By the id of the request. */
	readonly #meters = new Map<number, PageMeter>();
	readonly #followed = new Map<string, Followed>();

	constructor(host: MeterHost) {
		this.#host = host;
	}

	take(
		request: Extract<PageRequest, { kind: 'showMeter' | 'moveMeter' | 'hideMeter' }>,
		tell: (message: HostMessage) => void
	) {
		const { id } = request;
		switch (request.kind) {
			case 'showMeter':
				return this.#show(id, request.source, (error) => tell({ kind: 'refused', id, error }));
			case 'moveMeter': {
				const meter = this.#meters.get(id);
				if (!meter) return;
				meter.onCanvas.place = request.place;
				return this.#host.meterCanvas.moveMeters();
			}
			case 'hideMeter':
				return this.#hide(id);
		}
	}

	end() {
		for (const id of [...this.#meters.keys()]) this.#hide(id);
	}

	#show(id: number, source: StateSource, refuse: PageMeter['refuse']) {
		if (this.#meters.has(id)) return;
		if (this.#meters.size >= MOST_METERS) return refuse({ kind: 'busy' });
		const frame = this.#host.frame();
		if (!frame) return refuse({ kind: 'unavailable' });
		const place = { box: { x: 0, y: 0, width: 0, height: 0 }, shown: null };
		this.#meters.set(id, { source, onCanvas: { frame, place, level: SILENCE }, refuse });
		if (this.#followed.has(source.interface)) this.#showLevels(source.interface);
		else this.#follow(source.interface);
	}

	#hide(id: number) {
		const meter = this.#meters.get(id);
		if (!meter) return;
		this.#meters.delete(id);
		meter.takeOff?.();
		const { interface: interfaceName } = meter.source;
		if (this.#of(interfaceName).length > 0) return;
		this.#followed.get(interfaceName)?.stop();
		this.#followed.delete(interfaceName);
	}

	#follow(interfaceName: string) {
		const followed: Followed = { stop: () => {} };
		this.#followed.set(interfaceName, followed);
		followed.stop = this.#host.follow(
			interfaceName,
			(update) => {
				followed.levels = levelsAfter(update, followed.levels);
				this.#showLevels(interfaceName);
			},
			(error) => {
				for (const [id, { refuse }] of this.#of(interfaceName)) {
					this.#hide(id);
					refuse(error);
				}
			}
		);
	}

	/** Nothing yet when the host hasn't said that the module may read them. */
	#showLevels(interfaceName: string) {
		const levels = this.#followed.get(interfaceName)?.levels;
		if (!levels) return;
		for (const [, meter] of this.#of(interfaceName)) {
			meter.onCanvas.level = levels.get(meter.source.instance) ?? SILENCE;
			meter.takeOff ??= this.#host.meterCanvas.add(meter.onCanvas);
		}
		this.#host.meterCanvas.drawLevels();
	}

	#of(interfaceName: string) {
		return [...this.#meters].filter(([, { source }]) => source.interface === interfaceName);
	}
}

/** The `level` of every instance, which an interface has as a live field. */
function levelsAfter({ messages, live }: StoreUpdate, levels = new Map<string, Level>()) {
	for (const message of messages) {
		if (message.kind === 'snapshot') {
			levels.clear();
			for (const { instance, state } of message.entries) {
				levels.set(instance, readLevel((state as Record<string, unknown>).level));
			}
		} else if (message.kind === 'removed') {
			levels.delete(message.instance);
		}
	}
	for (const { instance, field, value } of live) {
		if (field === 'level') levels.set(instance, readLevel(value));
	}
	return levels;
}
