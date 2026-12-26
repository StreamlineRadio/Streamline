import type { HostErrorKind, ModuleToast, StateMessage } from '@streamline/components';
import { describe, expectTypeOf, it } from 'vitest';
import type { CommandError, LiveValue, StoreMessage, ToastKind } from '../lib/bindings';

type ForPlugins<Message> = Message extends unknown ? Omit<Message, 'epoch' | 'seq'> : never;
type LiveMessage = Extract<StateMessage, { kind: 'live' }>;

/**
 * Plugins get types that are written by hand, because the ones that Rust generates are of the app.
 * `pnpm check` fails here when the two are no longer the same.
 */
describe('the types for plugins', () => {
	it('have every message of the store, without the numbers for its order', () => {
		expectTypeOf<Exclude<StateMessage, LiveMessage>>().branded.toEqualTypeOf<
			ForPlugins<StoreMessage>
		>();
	});

	it('have the source of a live value', () => {
		expectTypeOf<Omit<LiveMessage, 'kind' | 'changes'>>().branded.toEqualTypeOf<
			Omit<LiveValue, 'field' | 'value'>
		>();
	});

	it('have every reason why a command is refused', () => {
		expectTypeOf<HostErrorKind>().toEqualTypeOf<CommandError['kind']>();
	});

	it('have every kind of toast', () => {
		expectTypeOf<ModuleToast['kind']>().toEqualTypeOf<ToastKind>();
	});
});
