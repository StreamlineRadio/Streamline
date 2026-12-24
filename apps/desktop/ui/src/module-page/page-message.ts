const PAGE_EVENTS = ['opened', 'loaded', 'failed', 'used'] as const;

/**
 * What the page of a module tells the window around it: that it is there, whether the module has
 * loaded, and that the user pressed in it or gave it the focus. The code of the module can say the
 * same, so believe it no further than for the window that the module is in.
 */
export interface PageMessage {
	moduleId: string;
	event: (typeof PAGE_EVENTS)[number];
}

export function isPageMessage(data: unknown): data is PageMessage {
	const { moduleId, event } = (data ?? {}) as Partial<Record<keyof PageMessage, unknown>>;
	return typeof moduleId === 'string' && PAGE_EVENTS.some((pageEvent) => pageEvent === event);
}
