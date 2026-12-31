import type { SongDragPoint } from '@streamline/components';
import { elementUnderToasts } from '@streamline/components/internal';
import { commands, type CommandError, type HeldKeys } from '../lib/bindings';
import { SongDrag, addSongTarget, songTargetAt, type SongsOver } from '../lib/song-drag';
import type { HostMessage, PageRequest } from '../module-page/port-messages';
import { FramePresses, POINTER_NEWS, newsFromElsewhere } from './frame-press';

interface PageHost {
	windowId: string;
	/** The page can't tell where it is, or whether the user presses in it. Its frame can. */
	frame: () => HTMLIFrameElement | undefined;
}

type RequestOf<Kind extends PageRequest['kind']> = Extract<PageRequest, { kind: Kind }>;
type Refuse = (error: CommandError) => void;

/**
 * How long the page and the app may differ in when the user let go. When the pointer keeps still,
 * WebKit tells the app about 0.2 seconds after it lays out the page (`layOutPage`).
 */
const LET_GO_TIMEOUT = 1000;

/** The songs that the user drags out of the page of a module, and those that the page takes. */
export class PageSongDrags {
	readonly #host: PageHost;
	readonly #presses: FramePresses;
	#press: PagePress | undefined;
	#taking: { stop: () => void } | undefined;
	#permission: Promise<unknown> | undefined;

	constructor(host: PageHost) {
		this.#host = host;
		this.#presses = new FramePresses(host.windowId);
	}

	take(request: PageRequest, tell: (message: HostMessage) => void) {
		const refuse: Refuse = (error) => tell({ kind: 'refused', id: request.id, error });
		switch (request.kind) {
			case 'pressSongs':
				return this.#startPress();
			case 'dragSongs':
				return this.#start(request, refuse);
			case 'moveSongs':
				return this.#press?.move(request.at);
			case 'dropSongs':
				return this.#press?.drop(request.at);
			case 'cancelSongs':
				return this.#press?.end();
			case 'takeSongs':
				return this.#takeSongs(tell, refuse);
			case 'stopTakingSongs':
				return this.#stopTaking();
		}
	}

	/** The page says that the user presses or lets go in it. */
	hear(what: 'pressed' | 'letGo') {
		const frame = this.#host.frame();
		if (frame) void this.#presses.hear(what, frame);
	}

	/** The page is gone, or another one opens in the frame. */
	end() {
		this.#press?.end();
		this.#stopTaking();
	}

	/** Only a module that reads the library may know which songs there are. Asked once. */
	#mayDragSongs(): Promise<unknown> {
		return (this.#permission ??= commands.moduleMayDragSongs(this.#host.windowId));
	}

	#startPress() {
		this.#press?.end();
		const frame = this.#host.frame();
		if (frame) this.#press = new PagePress(frame, this.#presses);
	}

	async #start({ songIds, at }: RequestOf<'dragSongs'>, refuse: Refuse) {
		const press = this.#press;
		if (!press || !(await press.isReal) || !press.canStart) return refuse({ kind: 'denied' });
		const allowed = this.#mayDragSongs();
		allowed.catch((err) => {
			press.end();
			refuse(err);
		});
		press.start(() => allowed.then(() => songIds), at);
	}

	async #takeSongs(tell: (message: HostMessage) => void, refuse: Refuse) {
		if (this.#taking) return;
		const taking = { stop: () => {} };
		this.#taking = taking;
		try {
			await this.#mayDragSongs();
		} catch (err) {
			return refuse(err as CommandError);
		}
		const frame = this.#host.frame();
		// All of the window, since the frame itself is no target of the pointer during a drag of the app.
		if (this.#taking !== taking || !frame?.parentElement) return;
		taking.stop = addSongTarget({
			element: frame.parentElement,
			hover: (over) =>
				tell({
					kind: 'songsDragged',
					drag: over ? { kind: 'over', ...inPage(frame, over) } : { kind: 'left' }
				}),
			drop: (songIds, over) =>
				tell({ kind: 'songsDragged', drag: { kind: 'dropped', songIds, ...inPage(frame, over) } })
		});
	}

	#stopTaking() {
		this.#taking?.stop();
		this.#taking = undefined;
	}
}

/**
 * A press in the page of a module, which can become a drag. The webview gives the pointer to that
 * page until the user lets go, and the app hears nothing of it. So the page tells where the songs
 * are and which keys are held. A lie about that only changes which window shows that it takes them.
 * For the drop the app itself knows that the user let go, over which window and with which keys.
 */
class PagePress {
	/** Whether the user pressed in the page at all. On Windows the system has to say so first. */
	readonly isReal: Promise<boolean>;
	/** The page that the pointer was over when the app first knew that the button is down. */
	readonly #beganOver: Promise<MessageEventSource | null>;
	readonly #frame: HTMLIFrameElement;
	readonly #presses: FramePresses;
	readonly #listening = new AbortController();
	#drag: SongDrag | undefined;
	/** Where the page says they are, for the next animation frame: it can send more than that. */
	#movedTo: SongDragPoint | undefined;
	/** Where the page says that the user let go. */
	#droppedAt: SongDragPoint | undefined;
	/** The app saw that the button is up. */
	#isLetGo = false;
	/** Whether the pointer was outside of the page the last time that the button was down. */
	#isOutside = false;
	/** Where the app heard of the pointer again, and what is held with it. */
	#heardAt: SongDragPoint | undefined;
	/** Whether the user pressed elsewhere since then. Only the system knows. */
	#isPressedAgain: Promise<boolean> | undefined;
	/** What the system says was held when the app saw that the button is up. */
	#heldKeys: Promise<HeldKeys | null> | undefined;
	/** And whether the user pressed somewhere else than in the page. */
	#wasElsewhere: Promise<boolean> | undefined;

	constructor(frame: HTMLIFrameElement, presses: FramePresses) {
		this.#frame = frame;
		this.#presses = presses;
		const listening = { capture: true, signal: this.#listening.signal };
		for (const type of POINTER_NEWS) {
			window.addEventListener(type, (event) => this.#hearNews(event), listening);
		}
		window.addEventListener('keydown', (event) => this.#cancelOnEscape(event), listening);
		this.isReal = presses.isIn(frame);
		this.#beganOver = this.isReal.then((isReal) => (isReal ? presses.pageUnderPointer() : null));
		this.isReal.then((isReal) => {
			if (!isReal) return this.end();
			// Not sooner: the app can hear only now that the pointer came over the page, before the press.
			window.addEventListener('pointerover', (event) => this.#hearPointer(event), listening);
			window.addEventListener('pointermove', (event) => this.#hearPointer(event), listening);
			window.addEventListener('pointerout', (event) => this.#endWhenBefore(event), listening);
			this.#watch();
		});
	}

	get isOver(): boolean {
		return this.#listening.signal.aborted;
	}

	/** One drag for each press. */
	get canStart(): boolean {
		return !this.isOver && !this.#drag;
	}

	start(songIds: () => Promise<string[]>, at: SongDragPoint) {
		this.#drag = new SongDrag(songIds, this.#frame.parentElement);
		this.#movedTo ??= inApp(this.#frame, at);
	}

	move(at: SongDragPoint) {
		if (!this.#isLetGo) this.#movedTo = inApp(this.#frame, at);
	}

	async drop(at: SongDragPoint) {
		if (!(await this.isReal)) return;
		const point = inApp(this.#frame, at);
		const ownWindow = this.#frame.parentElement;
		// The app hears nothing of a pointer over the page, and these songs are of the page anyway.
		if (ownWindow?.contains(elementUnderToasts(point.x, point.y))) return this.#finish(point);
		this.#droppedAt = point;
		this.#finishOutside();
	}

	/** With a drag still going, that goes nowhere. */
	end() {
		this.#listening.abort();
		this.#drag?.cancel();
	}

	/** Every animation frame, until the button is up. */
	async #watch() {
		const pointer = await this.#presses.pointer(this.#frame);
		if (this.isOver || this.#isLetGo) return;
		if (!pointer) return this.#letGo();
		this.#isOutside = pointer === 'outside';
		requestAnimationFrame(() => {
			if (this.isOver) return;
			this.#showMove();
			this.#watch();
		});
	}

	#showMove() {
		if (!this.#drag || !this.#movedTo) return;
		this.#drag.move(this.#movedTo);
		this.#movedTo = undefined;
	}

	/** The user presses or lets go elsewhere, so this press is over or was never here. */
	async #hearNews(event: Event) {
		const news = newsFromElsewhere(event, this.#frame);
		if (!news) return;
		const { what, page } = news;
		if (page) {
			// Any page can say this at any time, so it only ends a sure press when it can be true.
			const beganOver = await this.#beganOver;
			const isSure = beganOver === this.#frame.contentWindow;
			if (isSure && this.#presses.isStillDown) return;
			const hasToBeThere = isSure || (what === 'pressed' && beganOver !== page);
			if (hasToBeThere && (await this.#presses.pageUnderPointer()) !== page) return;
		}
		this.end();
	}

	/** The user went on before the press, so it was not in this page. */
	#endWhenBefore(event: PointerEvent): boolean {
		const isBefore = this.#presses.isFromBefore(event);
		if (isBefore) this.end();
		return isBefore;
	}

	#hearPointer(event: PointerEvent) {
		if (event.buttons !== 0 || this.#endWhenBefore(event)) return;
		// A drag of the browser itself, such as of text, leaves `:active` on the frame where it ended.
		// Then nobody pressed there.
		if (this.#frame.matches(':active')) return this.end();
		this.#heardAt ??= {
			x: event.clientX,
			y: event.clientY,
			shift: event.shiftKey,
			copy: event.ctrlKey || event.altKey
		};
		this.#isPressedAgain ??= this.#presses.isPressedAgain();
		this.#letGo();
		this.#finishOutside();
	}

	/** The focus stays in the app when the page refuses it, and then so do the keys. */
	#cancelOnEscape(event: KeyboardEvent) {
		if (event.key !== 'Escape' || !this.#drag) return;
		event.stopPropagation();
		this.end();
	}

	#letGo() {
		if (this.#isLetGo) return;
		this.#isLetGo = true;
		this.#heldKeys = this.#presses.heldKeys();
		this.#wasElsewhere = this.#presses.wasElsewhere(this.#frame);
		layOutPage();
		setTimeout(() => !this.isOver && this.end(), LET_GO_TIMEOUT);
	}

	/**
	 * Once both the page and the app say so. After a click the pointer also goes elsewhere. A key
	 * counts when the page and the system say that it is held: the page knows it best, but it could
	 * say anything. Where the system can't tell, the app goes by the keys that it heard.
	 */
	async #finishOutside() {
		const [dropped, heard] = [this.#droppedAt, this.#heardAt];
		if (!dropped || !heard || !this.#isOutside) return;
		if (songTargetAt(dropped.x, dropped.y) !== songTargetAt(heard.x, heard.y)) return this.end();
		if ((await this.#isPressedAgain) || (await this.#wasElsewhere)) return this.end();
		const held = (await this.#heldKeys) ?? heard;
		const [shift, copy] = [dropped.shift && held.shift, dropped.copy && held.copy];
		this.#finish({ ...dropped, shift, copy });
	}

	#finish(at: SongDragPoint) {
		if (this.isOver) return;
		this.#listening.abort();
		this.#drag?.drop(at).catch((err) => console.warn('cannot drop the songs', err));
	}
}

/** Has the browser lay out the page once, for `LET_GO_TIMEOUT`. Nothing of it shows. */
function layOutPage() {
	const changed = document.createElement('div');
	changed.className = 'fixed';
	document.body.append(changed);
	changed.getBoundingClientRect();
	changed.remove();
}

/** The page has coordinates of its own, from the corner of its frame. */
function inPage(frame: HTMLIFrameElement, over: SongsOver): SongsOver {
	const { left, top } = frame.getBoundingClientRect();
	return { ...over, x: over.x - left, y: over.y - top };
}

/** Without anything else that the page may have put in: this goes on to other modules. */
function inApp(frame: HTMLIFrameElement, { x, y, shift, copy }: SongDragPoint): SongDragPoint {
	const { left, top } = frame.getBoundingClientRect();
	return { x: x + left, y: y + top, shift, copy };
}
