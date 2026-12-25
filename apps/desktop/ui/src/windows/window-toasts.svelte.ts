import type { ModuleToast, ShowToast } from '@streamline/components';
import { untrack } from 'svelte';

export interface WindowToast extends Required<ModuleToast> {
	id: number;
	/** A toast that lasts, hidden by its X: it shows as an icon in the title bar and not in the window. */
	folded: boolean;
	/** How often the module said the same thing while this toast was open. Each starts the countdown again. */
	repeats: number;
}

/** The toasts open in each module window, oldest first. */
export class WindowToasts {
	#open = $state.raw<Record<string, WindowToast[]>>({});
	#nextId = 1;
	/** How many toasts each window draws at once. The rest wait in its "+N". */
	#fits: Record<string, number> = {};
	/** How many calls of `showToast` hold each toast open, which then closes with the last of them. */
	#holders: Record<number, number> = {};

	in(windowId: string): WindowToast[] {
		return this.#open[windowId] ?? [];
	}

	/** How many toasts of the window are folded into its icon. */
	foldedIn(windowId: string): number {
		return this.in(windowId).filter((toast) => toast.folded).length;
	}

	/** How many problems a window without room for toasts has: also those that only wait to be seen. */
	problemsIn(windowId: string): number {
		return this.in(windowId).filter(
			({ kind, folded }) => folded || kind === 'warning' || kind === 'error'
		).length;
	}

	/** Tells how many toasts the window draws at once, as it gets its size. */
	setFit(windowId: string, fits: number) {
		this.#fits[windowId] = fits;
	}

	/**
	 * The `showToast` the module in the window gets. The same kind and text as a toast that is open
	 * adds no toast: the open one keeps its place and its countdown starts again, so a key held
	 * down that is refused at every repeat stays one toast. One that waits undrawn comes to the
	 * front, or the repeat would show nothing. Another text stacks. The toast closes with the last
	 * call that showed it, or with its X.
	 */
	showIn(windowId: string): ShowToast {
		return ({ kind, text, lasting = false }) => {
			let toastId = this.#nextId;
			this.#change(windowId, (open) => {
				const same = open.find((toast) => toast.kind === kind && toast.text === text);
				if (same) {
					toastId = same.id;
					this.#holders[same.id] = (this.#holders[same.id] ?? 0) + 1;
					const repeated = { ...same, repeats: same.repeats + 1 };
					return this.#waitsUndrawn(windowId, open, same)
						? [...open.filter((toast) => toast !== same), repeated]
						: open.map((toast) => (toast === same ? repeated : toast));
				}
				this.#nextId++;
				this.#holders[toastId] = 1;
				return [...open, { id: toastId, kind, text, lasting, folded: false, repeats: 0 }];
			});
			let released = false;
			return () => {
				if (released) return;
				released = true;
				const holders = (this.#holders[toastId] ?? 0) - 1;
				if (holders > 0) this.#holders[toastId] = holders;
				else this.close(windowId, toastId);
			};
		};
	}

	close(windowId: string, toastId: number) {
		delete this.#holders[toastId];
		this.#change(windowId, (open) =>
			open.some((toast) => toast.id === toastId)
				? open.filter((toast) => toast.id !== toastId)
				: open
		);
	}

	/** Hides a toast that lasts. A toast with a countdown has nothing to fold into, so it stays open. */
	fold(windowId: string, toastId: number) {
		this.#change(windowId, (open) =>
			open.map((toast) =>
				toast.id === toastId && toast.lasting ? { ...toast, folded: true } : toast
			)
		);
	}

	/** Opens the folded toasts of the window in front of the newer ones, as the click on the icon asks to see them. */
	unfoldAll(windowId: string) {
		this.#change(windowId, (open) =>
			open.some((toast) => toast.folded)
				? [
						...open.filter((toast) => !toast.folded),
						...open.filter((toast) => toast.folded).map((toast) => ({ ...toast, folded: false }))
					]
				: open
		);
	}

	forget(windowId: string) {
		for (const { id } of this.in(windowId)) delete this.#holders[id];
		delete this.#fits[windowId];
		this.#open = Object.fromEntries(Object.entries(this.#open).filter(([id]) => id !== windowId));
	}

	/** Whether the toast is past the ones the window draws, counting the newest first and not the folded. */
	#waitsUndrawn(windowId: string, open: WindowToast[], toast: WindowToast) {
		const drawn = open.filter((candidate) => !candidate.folded);
		return (
			!toast.folded && drawn.length - 1 - drawn.indexOf(toast) >= (this.#fits[windowId] ?? Infinity)
		);
	}

	/**
	 * Not tracked: a module may show or close a toast in an effect of its own, which must not run
	 * again each time a toast comes or goes, in any window.
	 */
	#change(windowId: string, change: (open: WindowToast[]) => WindowToast[]) {
		untrack(() => {
			const open = this.in(windowId);
			const changed = change(open);
			if (changed !== open) this.#open = { ...this.#open, [windowId]: changed };
		});
	}
}
