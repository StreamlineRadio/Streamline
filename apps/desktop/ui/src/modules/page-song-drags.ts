import type { SongDragPoint } from '@streamline/components';
import { elementUnderToasts } from '@streamline/components/internal';
import { commands, type CommandError } from '../lib/bindings';
import { SongDrag, addSongTarget, songTargetAt, type SongsOver } from '../lib/song-drag';
import type { HostMessage, PageRequest } from '../module-page/port-messages';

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
	#press: PagePress | undefined;
	#taking: { stop: () => void } | undefined;
	#permission: Promise<unknown> | undefined;

	constructor(host: PageHost) {
		this.#host = host;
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
		if (frame?.matches(':active')) this.#press = new PagePress(frame);
	}

	#start({ songIds, at }: RequestOf<'dragSongs'>, refuse: Refuse) {
		const press = this.#press;
		if (!press || press.isOver) return refuse({ kind: 'denied' });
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
	readonly #frame: HTMLIFrameElement;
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

	constructor(frame: HTMLIFrameElement) {
		this.#frame = frame;
		const listening = { capture: true, signal: this.#listening.signal };
		window.addEventListener('pointerover', (event) => this.#hearPointer(event), listening);
		window.addEventListener('pointermove', (event) => this.#hearPointer(event), listening);
		window.addEventListener('keydown', (event) => this.#cancelOnEscape(event), listening);
		this.#watch();
	}

	get isOver(): boolean {
		return this.#listening.signal.aborted;
	}

	start(songIds: () => Promise<string[]>, at: SongDragPoint) {
		if (this.#drag) return;
		this.#drag = new SongDrag(songIds, this.#frame.parentElement);
		this.move(at);
	}

	move(at: SongDragPoint) {
		if (!this.#isLetGo) this.#movedTo = inApp(this.#frame, at);
	}

	drop(at: SongDragPoint) {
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

	/** Every animation frame: the page can't change what the browser says about its frame. */
	#watch() {
		if (this.isOver) return;
		if (this.#movedTo) this.#drag?.move(this.#movedTo);
		this.#movedTo = undefined;
		if (!this.#frame.matches(':active')) return this.#letGo();
		this.#isOutside = !this.#frame.matches(':hover');
		requestAnimationFrame(() => this.#watch());
	}

	#hearPointer(event: PointerEvent) {
		if (event.buttons !== 0) return;
		// A drag of the browser itself, such as of text, leaves `:active` on the frame where it ended.
		// Then nobody pressed there.
		if (this.#frame.matches(':active')) return this.end();
		this.#heardAt ??= {
			x: event.clientX,
			y: event.clientY,
			shift: event.shiftKey,
			copy: event.ctrlKey || event.altKey
		};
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
		layOutPage();
		setTimeout(() => !this.isOver && this.end(), LET_GO_TIMEOUT);
	}

	/**
	 * Once both the page and the app say so. After a click the pointer also goes elsewhere. A key
	 * counts when both say that it is held: the page knows it best, but it could say anything.
	 */
	#finishOutside() {
		const [dropped, heard] = [this.#droppedAt, this.#heardAt];
		if (!dropped || !heard || !this.#isOutside) return;
		if (songTargetAt(dropped.x, dropped.y) !== songTargetAt(heard.x, heard.y)) return this.end();
		const [shift, copy] = [dropped.shift && heard.shift, dropped.copy && heard.copy];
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
