const PAGE_EVENTS = [
	'opened',
	'loaded',
	'failed',
	'used',
	'focused',
	'pressed',
	'letGo',
	'here'
] as const;

/**
 * What the page of a module tells the window around it: that it is there, whether the module has
 * loaded, that the user pressed in it (`used`) or that it got the focus, when the user presses and
 * lets go in it, and the answer to `ARE_YOU_THERE`. The code of the module can say the same, so believe
 * it no further than for the window that the module is in. A press also ends the drags of other
 * modules, which is all it can do to them.
 */
export interface PageMessage {
	moduleId: string;
	event: (typeof PAGE_EVENTS)[number];
}

/** What the window asks the page of a module. One that hangs can't answer. */
export const ARE_YOU_THERE = 'streamline: are you there?';

export function isPageMessage(data: unknown): data is PageMessage {
	const { moduleId, event } = (data ?? {}) as Partial<Record<keyof PageMessage, unknown>>;
	return typeof moduleId === 'string' && PAGE_EVENTS.some((pageEvent) => pageEvent === event);
}
