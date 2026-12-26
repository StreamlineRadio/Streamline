import type { ModuleDialog, ModuleQuestion } from '@streamline/components';
import type { WindowDialogs } from '@streamline/components/internal';
import type { CommandError } from '../lib/bindings';
import type { HostMessage, PageRequest } from '../module-page/port-messages';
import { FramePresses } from './frame-press';

const LONGEST_TITLE = 100;
const LONGEST_TEXT = 1000;
const LONGEST_BUTTON = 40;

/** How long a window opens no new dialog after the user closed one, unless the user presses in it. */
const PAUSE_AFTER_CLOSE_MS = 2000;

/** A dialog that its page keeps replacing is never there long enough to close it. */
const LEAST_BETWEEN_MS = 1000;

/** A dialog that is open for the page of a module. */
export type OpenDialog = {
	/** Closes it with what the module gets. */
	answer: (value: unknown) => void;
	/** The user closed it. */
	dismiss: () => void;
} & ({ kind: 'question'; question: ModuleQuestion } | { kind: 'page'; dialog: ModuleDialog });

/**
 * The dialogs that the page of a module opens over its window, one at a time. They take the focus and
 * are in front of all windows. So the user has to be at work in this window, and a module that opens
 * another one each time that the user closes it has to wait, which leaves the time to go elsewhere.
 */
export class PageDialogs {
	current = $state.raw<OpenDialog>();
	readonly #windowDialogs: WindowDialogs | undefined;
	readonly #presses: FramePresses;
	#pausedUntil = 0;

	/** A window of the system has no `windowDialogs`: it shows nothing but the page. */
	constructor(windowId: string, windowDialogs: WindowDialogs | undefined) {
		this.#windowDialogs = windowDialogs;
		this.#presses = new FramePresses(windowId);
	}

	take(
		request: Extract<PageRequest, { kind: 'ask' | 'openDialog' }>,
		tell: (message: HostMessage) => void
	) {
		const { id } = request;
		const refuse = (error: CommandError) => tell({ kind: 'refused', id, error });
		if (this.current || this.#windowDialogs?.isOpen()) return refuse({ kind: 'busy' });
		const isAtWork = !document.hidden && (this.#windowDialogs?.isInFocus() ?? true);
		if (!isAtWork || this.#isPaused) return refuse({ kind: 'denied' });

		const close = (value: unknown, pause?: number) => {
			if (this.current !== opened) return;
			this.current = undefined;
			if (pause !== undefined) this.#pausedUntil = Date.now() + pause;
			tell({ kind: 'answered', id, value });
		};
		const isQuestion = request.kind === 'ask';
		const answer = (value: unknown) => close(value, isQuestion ? 0 : undefined);
		const dismiss = () => close(isQuestion ? false : undefined, PAUSE_AFTER_CLOSE_MS);
		const shown =
			request.kind === 'ask'
				? { kind: 'question' as const, question: shortened(request.question) }
				: { kind: 'page' as const, dialog: withShortTitle(request.dialog) };
		const opened: OpenDialog = { answer, dismiss, ...shown };
		this.current = opened;
		this.#pausedUntil = Date.now() + LEAST_BETWEEN_MS;
	}

	/** The page says that the user presses in it, which only counts when the frame says so too. */
	async hearPress(frame: HTMLIFrameElement) {
		if (this.#isPaused && (await this.#presses.isIn(frame))) this.#pausedUntil = 0;
	}

	/** The page is gone, or another one opens in the frame. */
	end() {
		this.current = undefined;
	}

	get #isPaused() {
		return Date.now() < this.#pausedUntil;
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
