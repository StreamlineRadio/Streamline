import type { ModuleToast, ShowToast } from '@streamline/components';

export interface WindowToast extends ModuleToast {
	id: number;
}

/** The toasts open in each module window, oldest first. */
export class WindowToasts {
	#open = $state.raw<Record<string, WindowToast[]>>({});
	#nextId = 1;

	in(windowId: string): WindowToast[] {
		return this.#open[windowId] ?? [];
	}

	/** The `showToast` the module in the window gets. */
	showIn(windowId: string): ShowToast {
		return ({ kind, text }) => {
			const id = this.#nextId++;
			this.#open = { ...this.#open, [windowId]: [...this.in(windowId), { id, kind, text }] };
			return () => this.close(windowId, id);
		};
	}

	close(windowId: string, toastId: number) {
		const open = this.in(windowId);
		if (!open.some((toast) => toast.id === toastId)) return;
		this.#open = { ...this.#open, [windowId]: open.filter((toast) => toast.id !== toastId) };
	}

	forget(windowId: string) {
		this.#open = Object.fromEntries(Object.entries(this.#open).filter(([id]) => id !== windowId));
	}
}
