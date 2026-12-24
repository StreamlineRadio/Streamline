import type { ModuleToast, ShowToast } from '@streamline/components';
import { untrack } from 'svelte';

export interface WindowToast extends Required<ModuleToast> {
	id: number;
	/** A toast that lasts, hidden by its X: it shows as an icon in the title bar and not in the window. */
	folded: boolean;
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

	/** The `showToast` the module in the window gets. */
	showIn(windowId: string): ShowToast {
		return ({ kind, text, lasting = false }) => {
			const id = this.#nextId++;
			this.#change(windowId, (open) => [...open, { id, kind, text, lasting, folded: false }]);
			return () => this.close(windowId, id);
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

	unfoldAll(windowId: string) {
		this.#change(windowId, (open) => open.map((toast) => ({ ...toast, folded: false })));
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
