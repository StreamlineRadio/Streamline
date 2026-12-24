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

	in(windowId: string): WindowToast[] {
		return this.#open[windowId] ?? [];
	}

	/** How many toasts of the window are folded into its icon. */
	foldedIn(windowId: string): number {
		return this.in(windowId).filter((toast) => toast.folded).length;
	}

	/**
	 * The `showToast` the module in the window gets. The same kind and text as a toast that is open
	 * adds no toast: the open one keeps its place and its countdown starts again, so a key held
	 * down that is refused at every repeat stays one toast. Another text stacks.
	 */
	showIn(windowId: string): ShowToast {
		return ({ kind, text, lasting = false }) => {
			let toastId = this.#nextId;
			this.#change(windowId, (open) => {
				const same = open.find((toast) => toast.kind === kind && toast.text === text);
				if (same) {
					toastId = same.id;
					return open.map((toast) =>
						toast === same ? { ...toast, repeats: toast.repeats + 1 } : toast
					);
				}
				this.#nextId++;
				return [...open, { id: toastId, kind, text, lasting, folded: false, repeats: 0 }];
			});
			return () => this.close(windowId, toastId);
		};
	}

	close(windowId: string, toastId: number) {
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
		this.#open = Object.fromEntries(Object.entries(this.#open).filter(([id]) => id !== windowId));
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
