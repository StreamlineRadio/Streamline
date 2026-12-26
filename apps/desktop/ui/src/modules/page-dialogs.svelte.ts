import type { ModuleDialog, ModuleQuestion } from '@streamline/components';
import type { WindowDialogs } from '@streamline/components/internal';
import type { CommandError } from '../lib/bindings';
import type { HostMessage, PageRequest } from '../module-page/port-messages';
import { FramePresses } from './frame-press';
import { hiddenCharacter } from './shown-text';

const LONGEST_TITLE = 100;
const LONGEST_TEXT = 1000;
const LONGEST_BUTTON = 40;

/** How long the next dialog of a window waits after the user closed one, unless the user presses in it. */
const PAUSE_AFTER_CLOSE_MS = 2000;

/** A dialog that its page keeps replacing is never there long enough to close it. */
const LEAST_BETWEEN_MS = 1000;

type ShownDialog =
	{ kind: 'question'; question: ModuleQuestion } | { kind: 'page'; dialog: ModuleDialog };

/** A dialog that is open for the page of a module. */
export type OpenDialog = {
	/** Closes it with what the module gets. */
	answer: (value: unknown) => void;
	/** The user closed it. */
	dismiss: () => void;
	/**
	 * Whether a page in it gets the focus once it is there. The page can keep every key from the app
	 * then, so the user has to be at work in this window, and not in a question of the app just before.
	 */
	takesKeyboard: () => boolean;
} & ShownDialog;

/**
 * The dialogs that the page of a module opens over its window, one at a time. They take the focus and
 * are in front of all windows. So the user has to be at work in this window, and a module that opens
 * another one each time that the user closes it has to wait, which leaves the time to go elsewhere.
 *
 * It waits and is not refused, because the app can miss a press: the page tells of it in a message,
 * and once the button is up, nothing shows any more that it was down. It never knows of a key.
 */
export class PageDialogs {
	current = $state.raw<OpenDialog>();
	readonly #windowDialogs: WindowDialogs | undefined;
	readonly #presses: FramePresses;
	#pausedUntil = 0;
	/** What the page asked for in a pause. */
	#waiting: { openNow: () => void; timer: ReturnType<typeof setTimeout> } | undefined;
	/** Until then, a dialog comes right after a question of the app, where the user was at work. */
	#followsQuestionUntil = 0;

	/** A window of the system has no `windowDialogs`: it shows nothing but the page. */
	constructor(windowId: string, windowDialogs: WindowDialogs | undefined) {
		this.#windowDialogs = windowDialogs;
		this.#presses = new FramePresses(windowId);
	}

	take(
		request: Extract<PageRequest, { kind: 'ask' | 'openDialog' }>,
		tell: (message: HostMessage) => void
	) {
		const refuse = (error: CommandError) => tell({ kind: 'refused', id: request.id, error });
		const shown =
			request.kind === 'ask'
				? { kind: 'question' as const, question: shortened(request.question) }
				: { kind: 'page' as const, dialog: withShortTitle(request.dialog) };
		const problem = problemIn(shown.kind === 'question' ? shown.question : shown.dialog);
		if (problem) return refuse({ kind: 'wrongPayload', problem });
		const refusal = (): CommandError | undefined => {
			if (this.current || this.#waiting || this.#windowDialogs?.isOpen()) return { kind: 'busy' };
			return this.#isAtWork ? undefined : { kind: 'denied' };
		};
		const openNow = () => {
			const error = refusal();
			if (error) refuse(error);
			else this.#open(shown, (value) => tell({ kind: 'answered', id: request.id, value }));
		};
		const pause = this.#pausedUntil - Date.now();
		if (pause <= 0 || refusal()) return openNow();
		this.#waiting = { openNow, timer: setTimeout(() => this.#stopWaiting()?.openNow(), pause) };
	}

	#open(shown: ShownDialog, tellAnswer: (value: unknown) => void) {
		const close = (value: unknown) => {
			if (this.current !== opened) return false;
			this.current = undefined;
			tellAnswer(value);
			return true;
		};
		const answer = (value: unknown) => {
			if (!close(value) || shown.kind === 'page') return;
			this.#pausedUntil = 0;
			this.#followsQuestionUntil = Date.now() + PAUSE_AFTER_CLOSE_MS;
		};
		const dismiss = () => {
			if (!close(shown.kind === 'question' ? false : undefined)) return;
			this.#pausedUntil = Date.now() + PAUSE_AFTER_CLOSE_MS;
		};
		const followsQuestion = Date.now() < this.#followsQuestionUntil;
		const takesKeyboard = () => !followsQuestion && this.#isAtWork;
		const opened: OpenDialog = { answer, dismiss, takesKeyboard, ...shown };
		this.current = opened;
		this.#pausedUntil = Date.now() + LEAST_BETWEEN_MS;
	}

	/** The page says that the user presses in it, which only counts when the frame says so too. */
	async hearPress(frame: HTMLIFrameElement) {
		const isPaused = Date.now() < Math.max(this.#pausedUntil, this.#followsQuestionUntil);
		if (!isPaused || !(await this.#presses.isIn(frame))) return;
		this.#pausedUntil = 0;
		this.#followsQuestionUntil = 0;
		this.#stopWaiting()?.openNow();
	}

	/** The page is gone, or another one opens in the frame. */
	end() {
		this.#stopWaiting();
		this.current = undefined;
	}

	#stopWaiting() {
		const waiting = this.#waiting;
		clearTimeout(waiting?.timer);
		this.#waiting = undefined;
		return waiting;
	}

	/** Whether the user works in this window. One of the system is in front then. */
	get #isAtWork() {
		return !document.hidden && (this.#windowDialogs?.isInFocus() ?? document.hasFocus());
	}
}

const cut = (text: string, longest: number) =>
	text.length > longest ? `${text.slice(0, longest - 1)}…` : text;

const withShortTitle = <Titled extends { title?: string }>(titled: Titled): Titled => ({
	...titled,
	title: titled.title && cut(titled.title, LONGEST_TITLE)
});

const shortened = (question: ModuleQuestion): ModuleQuestion => ({
	...withShortTitle(question),
	text: cut(question.text, LONGEST_TEXT),
	confirm: cut(question.confirm, LONGEST_BUTTON),
	cancel: cut(question.cancel, LONGEST_BUTTON)
});

/** What keeps the user from seeing a text as it is, for the author of the module. */
function problemIn(texts: Partial<ModuleQuestion>): string | undefined {
	for (const name of ['title', 'text', 'confirm', 'cancel'] as const) {
		const shown = texts[name];
		if (shown === undefined) continue;
		if (!shown.trim()) return `${name} is empty`;
		// Only the text of a question has lines.
		const hidden = hiddenCharacter(name === 'text' ? shown.replace(/\r?\n/g, ' ') : shown);
		const code = hidden?.codePointAt(0)?.toString(16).toUpperCase().padStart(4, '0');
		if (code) return `${name} has U+${code} in it, which the user can't see`;
	}
}
