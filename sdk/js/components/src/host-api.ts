import type { AppInterfaces } from './interfaces.js';
import type { ShowToast } from './module-toast.js';

export { followState } from './follow-state.js';
export type * from './interfaces.js';
export type { ModuleToast, ShowToast } from './module-toast.js';

/**
 * What the `index.js` of a module exports. Streamline calls it once for every window of the module,
 * with an empty element that fills the window. The window says that it is loading until this is
 * done, so a promise keeps it waiting.
 */
export type Mount = (element: HTMLElement, hostApi: HostApi) => void | Promise<void>;

/**
 * What the `settings.js` of a module exports when its manifest has a `[settingsPage]`. Streamline
 * calls it each time that the user opens the settings, with an empty element that fills the place of
 * the page in the dialog. The dialog, its title and its buttons are of Streamline.
 */
export type MountSettings = (
	element: HTMLElement,
	hostApi: SettingsHostApi
) => void | Promise<void>;

/**
 * What the `dialog.js` of a module exports when it opens dialogs with `hostApi.openDialog`. Streamline
 * calls it for each of them, with an empty element that fills the place of the page in the dialog. The
 * dialog, its title and its X are of Streamline.
 */
export type MountDialog = (element: HTMLElement, hostApi: DialogHostApi) => void | Promise<void>;

/** What a module can do from each of its pages. */
type EveryHostApi = Pick<HostApi, 'instanceId' | 'language' | 'text' | 'rpc' | 'state' | 'engine'>;

/** What a module can do from its page in a dialog that it opened. */
export interface DialogHostApi extends EveryHostApi {
	readonly dialog: {
		/** What `openDialog` got as `value`. */
		readonly value: unknown;
		/**
		 * Says whether the page has something that isn't saved. Until it says otherwise, Streamline asks
		 * the user before the X or Escape closes the dialog.
		 */
		setUnsaved(unsaved: boolean): void;
		/** Closes the dialog at once. `openDialog` in the window gives the answer. */
		close(answer?: unknown): void;
	};
}

/** What a module can do from its page in the settings dialog. */
export interface SettingsHostApi extends EveryHostApi {
	readonly settings: {
		/**
		 * Follows the values of the settings in the manifest: at once, and after every change, also one
		 * in the form. Returns the function that stops it.
		 */
		follow(listener: (values: SettingValues) => void): () => void;
		/**
		 * Saves the value of a setting in the manifest, as the form does: for this window, or for all of
		 * them when the setting is shared. Rejects with a `HostError`, of the kind `wrongPayload` when the
		 * manifest doesn't allow the value.
		 */
		save(key: string, value: SettingValue): Promise<void>;
		/**
		 * Says whether the page has something that isn't saved, such as a wrong entry. Until it says
		 * otherwise, Streamline asks the user before it closes the dialog.
		 */
		setUnsaved(unsaved: boolean): void;
	};
}

export type SettingValue = boolean | number | string;

/** By the key in the manifest. */
export type SettingValues = Readonly<Record<string, SettingValue>>;

/** What a module can do from its web UI. It is the same in Streamline and in a window of its own. */
export interface HostApi {
	/**
	 * The instance behind this window: the target of a command for the logic of the module itself, and
	 * the source of its own state. All windows of a singleton have the same one.
	 */
	readonly instanceId: string;
	/**
	 * The language of the app, such as `nl`. It stays the same for as long as the page is open.
	 */
	readonly language: string;
	/**
	 * A text of the module in the language of the app, from `ui/messages/<language>.json`. When that
	 * doesn't have it, it is the one from `en.json`, and otherwise the key. Each `{name}` in the text
	 * becomes the value with that name.
	 */
	text(key: string, values?: Record<string, string | number>): string;
	/**
	 * Sends a command to an instance. The names of the command and of the arguments in the payload are
	 * in camelCase. Commands to one instance are done one at a time, in the order in which they were
	 * sent. Rejects with a `HostError`. When the page of the app hung, the answer can get lost. That is
	 * a `failed` too, and then the command may have been done.
	 *
	 * For an interface of the app, the command, its payload and its answer have their types. For one of
	 * another plugin the answer is unknown.
	 */
	rpc<Name extends InterfaceName, Command extends string & keyof Interface<Name>['commands']>(
		instanceId: string,
		interfaceName: KnownName<Name>,
		command: Command,
		...payload: Parameters<CommandOf<Name, Command>>
	): Promise<ReturnType<CommandOf<Name, Command>>>;
	readonly state: {
		/**
		 * Follows the state of every instance with one of these interfaces: a snapshot, and then every
		 * change. Returns the function that stops it.
		 */
		subscribe<Name extends InterfaceName>(
			interfaces: readonly KnownName<Name>[],
			listener: (message: StateMessage<Name>) => void
		): () => void;
	};
	/**
	 * The audio engine. Every sound of Streamline goes through it, one frame after the other, and it counts
	 * them: 48,000 a second, by the clock of the sound device. That of the system runs a little faster or
	 * slower, so count in frames and not in time for what has to fit exactly.
	 */
	readonly engine: {
		/**
		 * The first frame that the engine hasn't rendered yet, for a plan such as `playAt` of a deck. The
		 * count starts at 0 when Streamline starts, so don't keep it for the next time. It only goes up,
		 * goes on with another device, and is always a whole number.
		 *
		 * The engine is further by the time that you plan something with it. Plan 200 ms ahead at least, or
		 * your plan can be late. Rejects with the kind `unavailable` when Streamline runs without an audio
		 * engine, or is closing.
		 */
		now(): Promise<number>;
	};
	/**
	 * The name of this window: the part of its title that comes after the `title` in the manifest, such
	 * as "A" in "Deck: A". The user can give the window another name, which always wins. Once they empty
	 * that one, yours is back. Streamline keeps the name with the window, also for the next time that it
	 * starts.
	 *
	 * A window gets 10 names at once, and one more every second after that. Both reject with a
	 * `HostError` when the module isn't running.
	 */
	readonly windowName: {
		/**
		 * Shows this name. Give it in the language of the user. It is one line: over 100 characters it is
		 * cut off, and characters that nobody sees are left out. An empty text takes the name off, and the
		 * window has the `windowName` of the manifest again if there is one.
		 *
		 * Of the names that come too quickly only the last one waits, and the window has it as soon as
		 * there is a place again.
		 */
		set(name: string): Promise<void>;
		/**
		 * Shows the first of these names that no other window of the module in the layout has, also not one
		 * that the user gave. Gives that name, or `null` when none is free. A window that has one of them
		 * already keeps it, so you can do this each time that the page opens. Only the first 1,000 count.
		 *
		 * Rejects with the kind `busy` when the window had its names for now. A name of `set` that waits is
		 * gone after this.
		 */
		setFirstFree(names: readonly string[]): Promise<string | null>;
	};
	/** Shows a message in this window, and returns the function that closes it. */
	readonly showToast: ShowToast;
	/**
	 * Asks the user a question in a dialog of Streamline over this window. Gives `true` for the button
	 * `confirm`, and `false` for `cancel`, the X and Escape. It is refused when `openDialog` is.
	 */
	ask(question: ModuleQuestion): Promise<boolean>;
	/**
	 * Opens a dialog of Streamline over this window, with the page of the module that `dialog.js` fills.
	 * Gives what that page closes the dialog with, and `undefined` when the user closes it.
	 *
	 * Rejects with a `HostError`. The kind is `busy` when the window has a dialog already, `denied` when
	 * the user doesn't work in this window, and `wrongPayload` when a text is empty. When the user has
	 * only just closed the last one, it waits for a moment.
	 */
	openDialog(dialog: ModuleDialog): Promise<unknown>;
	/**
	 * Lets the user drag songs out of an element, such as a list, onto another window: a deck, or a
	 * module that takes them. `songsAt` gets what the user pressed, once the drag begins, and gives the
	 * ids of the songs that go along. Without any there is no drag. Returns the function that stops it.
	 *
	 * The manifest has to require `streamline:library@1`, with `read` or `control`.
	 */
	dragSongs(element: HTMLElement, songsAt: (pressed: Element) => string[]): () => void;
	/**
	 * Follows the songs that the user drags over this window, also those that come from it. Returns the
	 * function that stops it. The manifest has to require `streamline:library@1`, with `read` or
	 * `control`.
	 */
	takeSongs(listener: (drag: SongDrag) => void): () => void;
	/**
	 * Shows the level of an instance where the element is, such as that of a deck. Any interface with
	 * a live field `level` has one, and the manifest has to require it, with `read` or `control`. The
	 * meter goes up when the element is higher than wide, and otherwise to the right. It goes along
	 * when the element moves or changes its size. Returns the function that takes it away.
	 *
	 * Streamline draws the meter behind the page. So nothing that the element is in can have a
	 * background, and what the page puts over the element is in front of the meter.
	 */
	showMeter(element: HTMLElement, source: StateSource): () => void;
	/** The cover of a song, as a JPEG of at most this many pixels wide and high. `null` without one. */
	coverArt(songId: string, size: CoverSize): Promise<Blob | null>;
}

export type CoverSize = 64 | 256;

/** The texts show as they are, never as HTML. Streamline puts the title of the window before the title. */
export interface ModuleQuestion {
	title?: string;
	/** The only one with line breaks. */
	text: string;
	/** The button for "yes", such as "Delete". */
	confirm: string;
	/** The button for "no", which has the focus. */
	cancel: string;
	/** Whether `confirm` takes something away, so the button looks like it. */
	destructive?: boolean;
}

export interface ModuleDialog {
	/** Shows after the title of the window. */
	title?: string;
	/** Of the page, in pixels: from 160 to 900. It is narrower in a small window. */
	width: number;
	/** Of the page, in pixels: from 40 to 600. */
	height: number;
	/** For the page, as JSON. With several dialogs it can also say which one this is. */
	value?: unknown;
}

/**
 * Songs that the user drags over the window. The window only gets to know which ones when the user
 * lets go of them there. `fromHere` is true when they come from this window itself, so for a list
 * that means "move". It is false for songs of another window, also of the same module.
 *
 * A later 1.x version of the host API can have more kinds. Ignore one that you don't know.
 */
export type SongDrag =
	| ({ kind: 'over'; fromHere: boolean } & SongDragPoint)
	/** They are no longer over the window. This also comes right before `dropped`. */
	| { kind: 'left' }
	/** In the order in which they were dragged. The same song can be in it twice. */
	| ({ kind: 'dropped'; songIds: string[]; fromHere: boolean } & SongDragPoint);

/** Where the pointer is in the page, as `clientX` and `clientY` of an event, and what is held with it. */
export interface SongDragPoint {
	x: number;
	y: number;
	/** On a deck this means "play this now". */
	shift: boolean;
	/** Ctrl, or Option on a Mac: add the songs here, and leave them where they were too. */
	copy: boolean;
}

/**
 * The name of an interface, such as `streamline:deck@1`. `AppInterfaces` has those of the app, with
 * the types of what is in them. The name of one of another plugin is any other text.
 */
export type InterfaceName = keyof AppInterfaces | (string & {});

/**
 * The name itself, or those of the app in place of one such as `streamline:dekc@1` that the app
 * doesn't have, so that one is refused. A name that is any `string` is not. That is the way to use an
 * interface of a Streamline that is newer than this package.
 */
export type KnownName<Name> = Name extends keyof AppInterfaces
	? Name
	: Name extends `streamline:${string}`
		? keyof AppInterfaces
		: Name;

/** What is known of an interface of another plugin. */
interface OtherInterface {
	state: Record<string, unknown>;
	commands: Record<string, (payload?: object) => unknown>;
	events: Record<string, unknown>;
}

type Interface<Name> = Name extends keyof AppInterfaces ? AppInterfaces[Name] : OtherInterface;

/** `Extract` only tells TypeScript that it is a function. */
type CommandOf<Name, Command extends keyof Interface<Name>['commands']> = Extract<
	Interface<Name>['commands'][Command],
	(...payload: never[]) => unknown
>;

/** What an instance shows. A field can be missing, as in a deck that couldn't start. */
export type StateOf<Name extends InterfaceName> = Partial<Interface<Name>['state']>;

export interface StateSource<Name extends InterfaceName = string> {
	instance: string;
	interface: Name;
}

/**
 * A later 1.x version of the host API can have more kinds. Ignore one that you don't know: check for
 * the kinds that you use, and not for "anything else".
 */
export type StateMessage<Name extends InterfaceName = string> =
	/** All there is. It takes the place of everything that came before. Events may be lost. */
	{ kind: 'snapshot'; entries: StateEntry<Name>[] } | MessageAbout<Name>;

/** One for each name, so the name of the interface says what is in the state. */
type StateEntry<Name> = Name extends InterfaceName
	? StateSource<Name> & { state: StateOf<Name> }
	: never;

type MessageAbout<Name> = Name extends InterfaceName ? StateSource<Name> & Change<Name> : never;

type Change<Name extends InterfaceName> =
	/** The fields that changed. A new source starts with one, which may be empty. */
	| { kind: 'patch'; changes: StateOf<Name> }
	/** The latest value of live fields, at most 30 times a second. */
	| { kind: 'live'; changes: StateOf<Name> }
	/** The source is gone. */
	| { kind: 'removed' }
	| ({ kind: 'event' } & EventOf<Name>);

type EventOf<Name> = Name extends keyof AppInterfaces
	? NamedEvent<AppInterfaces[Name]['events']> | { event: LaterEvent; payload: unknown }
	: { event: string; payload: unknown };

type NamedEvent<Events> = {
	[Event in keyof Events]: { event: Event; payload: Events[Event] };
}[keyof Events];

/**
 * The name of an event that a later 1.x version of the interface has. It isn't one that you know, so
 * leave the event alone. The type is a text that no event has as its name. So a check for a name
 * leaves this one out, and what is left after all names that you know still has this one.
 */
export type LaterEvent = `later version: ${string}`;

/** Why Streamline or another module refused something. */
export interface HostError extends Error {
	/**
	 * A later 1.x version of the host API can have more kinds, so this is any text. Treat one that you
	 * don't know as `failed`.
	 */
	kind: HostErrorKind | (string & {});
	/** Only of `failed`: what the other module said. */
	reason?: string;
}

/** The kinds of this version. */
export type HostErrorKind =
	| 'unknownInterface'
	| 'unknownVersion'
	| 'unknownCommand'
	| 'wrongPayload'
	| 'tooLarge'
	| 'denied'
	| 'unavailable'
	| 'unsupported'
	| 'busy'
	| 'circular'
	| 'failed';
