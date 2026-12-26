import { describe, expectTypeOf, it } from 'vitest';
import {
	followState,
	type DeckState,
	type HostApi,
	type LibraryListsChanged,
	type LibraryPage,
	type StateMessage
} from './host-api';

const DECK = 'streamline:deck@1';
const LIBRARY = 'streamline:library@1';
const PLAYLIST = 'com.alice:playlist@1';

/** `pnpm check` reads what is in here. Nothing runs it. */
const inAPage = (page: (hostApi: HostApi) => void) => void page;

describe('hostApi.rpc', () => {
	it('knows the commands of the app, what they take and what they give', () => {
		inAPage(({ rpc }) => {
			expectTypeOf(rpc('deck-1', DECK, 'play')).resolves.toBeNull();
			expectTypeOf(rpc('deck-1', DECK, 'load', { song: 'a' })).resolves.toBeNumber();
			expectTypeOf(rpc('deck-1', DECK, 'loadIfIdle', { song: 'a' })).resolves.toEqualTypeOf<
				number | null
			>();
			const query = { folderId: 'all-media', offset: 0 };
			expectTypeOf(
				rpc('library', LIBRARY, 'readList', { query })
			).resolves.toEqualTypeOf<LibraryPage>();
			const isPlaying = true as boolean;
			expectTypeOf(rpc('deck-1', DECK, isPlaying ? 'pause' : 'play')).resolves.toBeNull();
		});
	});

	it('refuses a command that is not there, and a payload that does not fit', () => {
		inAPage(({ rpc }) => {
			// @ts-expect-error the command is `play`
			void rpc('deck-1', DECK, 'pley');
			// @ts-expect-error it needs the seconds
			void rpc('deck-1', DECK, 'seek');
			// @ts-expect-error they are called `seconds`
			void rpc('deck-1', DECK, 'seek', { second: 3 });
			// @ts-expect-error they are a number
			void rpc('deck-1', DECK, 'seek', { seconds: '3' });
			// @ts-expect-error the host refuses what it doesn't know
			void rpc('deck-1', DECK, 'seek', { seconds: 3, exact: true });
			// @ts-expect-error a song has one of the two
			void rpc('library', LIBRARY, 'findSongs', { songs: [{ title: 'a' }] });
			// @ts-expect-error it has no commands
			void rpc('master', 'streamline:master@1', 'play');
		});
	});

	it('takes any command of another plugin, and gives something unknown', () => {
		inAPage(({ rpc }) => {
			expectTypeOf(rpc('list-1', PLAYLIST, 'clear')).resolves.toBeUnknown();
			expectTypeOf(rpc('list-1', PLAYLIST, 'add', { song: 'a' })).resolves.toBeUnknown();
			const interfaceName = DECK as string;
			expectTypeOf(rpc('deck-1', interfaceName, 'play')).resolves.toBeUnknown();
			// @ts-expect-error the arguments have names
			void rpc('list-1', PLAYLIST, 'add', 'a');
		});
	});
});

describe('hostApi.state.subscribe', () => {
	it('knows the state of an interface of the app', () => {
		inAPage(({ state }) => {
			state.subscribe([DECK], (message) => {
				if (message.kind === 'snapshot') {
					expectTypeOf(message.entries[0].state).toEqualTypeOf<Partial<DeckState>>();
				} else if (message.kind === 'patch' || message.kind === 'live') {
					expectTypeOf(message.changes).toEqualTypeOf<Partial<DeckState>>();
					// @ts-expect-error it is `isPlaying`
					void message.changes.playing;
				}
			});
		});
	});

	it('knows the payload of an event by its name', () => {
		inAPage(({ state }) => {
			state.subscribe([DECK], (message) => {
				if (message.kind !== 'event') return;
				if (message.event === 'nearEnd') {
					expectTypeOf(message.payload.remaining).toBeNumber();
				} else if (message.event === 'loadFailed') {
					expectTypeOf(message.payload.reason).toBeString();
				}
				// @ts-expect-error it is `ended`
				if (message.event === 'end') return;
			});
		});
	});

	it('goes by the name of the interface when it follows more than one', () => {
		inAPage(({ state }) => {
			state.subscribe([DECK, LIBRARY, PLAYLIST], (message) => {
				if (message.kind === 'snapshot') {
					for (const entry of message.entries) {
						if (entry.interface === DECK) {
							expectTypeOf(entry.state).toEqualTypeOf<Partial<DeckState>>();
						} else if (entry.interface === PLAYLIST) {
							expectTypeOf(entry.state).toEqualTypeOf<Record<string, unknown>>();
						}
					}
				} else if (message.kind === 'event') {
					if (message.interface === LIBRARY && message.event === 'listsChanged') {
						expectTypeOf(message.payload).toEqualTypeOf<LibraryListsChanged>();
					} else if (message.interface === PLAYLIST) {
						expectTypeOf(message.event).toBeString();
						expectTypeOf(message.payload).toBeUnknown();
					}
				}
			});
		});
	});

	it('takes a list that is a constant', () => {
		const followed = [DECK, LIBRARY] as const;
		inAPage(({ state }) => {
			state.subscribe(followed, (message) => {
				if (message.kind === 'snapshot') return;
				expectTypeOf(message.interface).toEqualTypeOf<typeof DECK | typeof LIBRARY>();
			});
		});
	});

	it('is for interfaces that only the running page knows too', () => {
		inAPage(({ state }) => {
			state.subscribe([DECK] as string[], (message) => {
				expectTypeOf(message).toEqualTypeOf<StateMessage>();
			});
		});
	});
});

/** What a page does with every event it knows. An event that comes later must not end up in here. */
describe('an event of a later version', () => {
	it('is there today, so a page can not take it for the last one that it knows', () => {
		inAPage(({ state }) => {
			state.subscribe([DECK], (message) => {
				if (message.kind !== 'event') return;
				switch (message.event) {
					case 'nearEnd':
					case 'ended':
						return;
					case 'loadFailed':
						return expectTypeOf(message.payload.file).toBeString();
					default:
						expectTypeOf(message.payload).toBeUnknown();
						// @ts-expect-error there can be more of them
						message satisfies never;
				}
			});
		});
	});
});

describe('followState', () => {
	it('knows the state of an interface of the app', () => {
		inAPage((hostApi) => {
			followState(hostApi, DECK, (decks) => {
				expectTypeOf(decks).toEqualTypeOf<ReadonlyMap<string, Partial<DeckState>>>();
				// @ts-expect-error it is `isPlaying`
				void decks.get('deck-1')?.playing;
			});
		});
	});

	it('takes the state of another plugin from its author, or leaves it unknown', () => {
		interface Playlist {
			songs: string[];
		}
		inAPage((hostApi) => {
			followState<Playlist>(hostApi, PLAYLIST, (lists) => {
				expectTypeOf(lists).toEqualTypeOf<ReadonlyMap<string, Partial<Playlist>>>();
			});
			followState(hostApi, PLAYLIST, (lists) => {
				expectTypeOf(lists).toEqualTypeOf<ReadonlyMap<string, Record<string, unknown>>>();
			});
		});
	});
});
