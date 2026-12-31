import { describe, expectTypeOf, it } from 'vitest';
import {
	followState,
	type DeckState,
	type HostApi,
	type InterfaceName,
	type KnownName,
	type LibraryListsChanged,
	type LibraryPage,
	type LibraryState,
	type MountSettings,
	type StateMessage
} from './host-api';

const DECK = 'streamline:deck@1';
const LIBRARY = 'streamline:library@1';
const PLAYLIST = 'com.alice:playlist@1';
/** An interface of the app that this version of the package doesn't have. */
const NOT_THERE = 'streamline:dekc@1';

/** What `followState` tells, with the state that an author thinks it has. */
type Listener<State> = (states: ReadonlyMap<string, State>) => void;

/** `pnpm check` reads what is in here. Nothing runs it. */
const inAPage = (page: (hostApi: HostApi) => void) => void page;

describe('hostApi in the settings dialog', () => {
	it('has the settings, and what a page needs for its own state', () => {
		const mount: MountSettings = (_element, hostApi) => {
			hostApi.settings.follow((values) => {
				expectTypeOf(values.fade).toEqualTypeOf<boolean | number | string>();
			});
			expectTypeOf(hostApi.settings.save('fade', 3)).resolves.toBeVoid();
			followState(hostApi, DECK, (states) => {
				expectTypeOf(states).toEqualTypeOf<ReadonlyMap<string, Partial<DeckState>>>();
			});
			expectTypeOf(hostApi.rpc(hostApi.instanceId, DECK, 'play')).resolves.toBeNull();
			// @ts-expect-error there is no window to show it in
			hostApi.showToast({ kind: 'info', text: 'Hi' });
		};
		void mount;
	});
});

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
			const folder = { name: 'Jingles', parentId: null };
			expectTypeOf(rpc('library', LIBRARY, 'createFolder', folder)).resolves.toBeString();
			const move = { folderId: 'a', beforeId: 'b' };
			expectTypeOf(rpc('library', LIBRARY, 'moveFolder', { request: move })).resolves.toBeNull();
			const add = { folderId: 'a', songs: ['b'], beforeId: 3 };
			expectTypeOf(rpc('library', LIBRARY, 'addEntries', { request: add })).resolves.toEqualTypeOf<
				(number | null)[]
			>();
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
			// @ts-expect-error the id of an entry is a number
			void rpc('library', LIBRARY, 'removeEntries', { folderId: 'a', entries: ['b'] });
			// @ts-expect-error it has no commands
			void rpc('master', 'streamline:master@1', 'play');
		});
	});

	it('takes any command of another plugin, and gives something unknown', () => {
		inAPage(({ rpc }) => {
			expectTypeOf(rpc('list-1', PLAYLIST, 'clear')).resolves.toBeUnknown();
			expectTypeOf(rpc('list-1', PLAYLIST, 'add', { song: 'a' })).resolves.toBeUnknown();
			expectTypeOf(rpc('mixer-1', 'acme:mixer@1', 'mute')).resolves.toBeUnknown();
			// @ts-expect-error the arguments have names
			void rpc('list-1', PLAYLIST, 'add', 'a');
		});
	});

	it('refuses an interface that the app does not have, unless the name is any text', () => {
		inAPage(({ rpc }) => {
			// @ts-expect-error it is `streamline:deck@1`
			void rpc('deck-1', NOT_THERE, 'play');
			// @ts-expect-error there is only a version 1
			void rpc('deck-1', 'streamline:deck@2', 'play');
			const later: string = 'streamline:queue@1';
			expectTypeOf(rpc('queue-1', later, 'clear')).resolves.toBeUnknown();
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

	it('refuses an interface that the app does not have, unless the name is any text', () => {
		inAPage(({ state }) => {
			// @ts-expect-error it is `streamline:deck@1`
			state.subscribe([NOT_THERE], () => {});
			// @ts-expect-error also when the others are right
			state.subscribe([DECK, PLAYLIST, NOT_THERE], () => {});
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

	it('refuses another state for an interface of the app', () => {
		inAPage((hostApi) => {
			const library: Listener<Partial<LibraryState>> = () => {};
			const otherName: Listener<{ playing?: boolean }> = () => {};
			// @ts-expect-error a deck has the state of a deck
			followState(hostApi, DECK, library);
			// @ts-expect-error it is `isPlaying`
			followState(hostApi, DECK, otherName);
			// @ts-expect-error the app says what the state is
			followState<{ playing: boolean }>(hostApi, DECK, () => {});
		});
	});

	it('takes the state of another plugin from its author, or leaves it unknown', () => {
		interface Playlist {
			songs: string[];
		}
		const show: Listener<Partial<Playlist>> = () => {};
		inAPage((hostApi) => {
			followState(hostApi, PLAYLIST, show);
			followState(hostApi, 'acme:playlist@1', show);
			followState(hostApi, PLAYLIST, (lists: ReadonlyMap<string, Partial<Playlist>>) => {
				expectTypeOf(lists.get('list-1')?.songs).toEqualTypeOf<string[] | undefined>();
			});
			followState(hostApi, PLAYLIST, (lists) => {
				expectTypeOf(lists).toEqualTypeOf<ReadonlyMap<string, Record<string, unknown>>>();
			});
		});
	});

	it('refuses an interface that the app does not have, unless the name is any text', () => {
		interface Queue {
			songs: string[];
		}
		inAPage((hostApi) => {
			// @ts-expect-error it is `streamline:deck@1`
			followState(hostApi, NOT_THERE, () => {});
			const later: string = 'streamline:queue@1';
			followState(hostApi, later, (queues) => {
				expectTypeOf(queues).toEqualTypeOf<ReadonlyMap<string, Record<string, unknown>>>();
			});
			const show: Listener<Partial<Queue>> = () => {};
			followState(hostApi, later, show);
		});
	});
});

/** The form of `docs/plugins/js-sdk.md` for a generic function of an author. */
describe('a helper of an author that takes the name of an interface', () => {
	function followCount<Name extends InterfaceName>(
		hostApi: HostApi,
		interfaceName: KnownName<Name>,
		show: (count: number) => void
	) {
		return followState<Name>(hostApi, interfaceName, (states) => show(states.size));
	}

	it('takes the names that hostApi takes, and no other', () => {
		inAPage((hostApi) => {
			followCount(hostApi, DECK, () => {});
			followCount(hostApi, PLAYLIST, () => {});
			// @ts-expect-error it is `streamline:deck@1`
			followCount(hostApi, NOT_THERE, () => {});
		});
	});

	it('can not take the name as a plain `Name`', () => {
		function plain<Name extends InterfaceName>(hostApi: HostApi, interfaceName: Name) {
			// @ts-expect-error it has to be a `KnownName<Name>`
			return followState<Name>(hostApi, interfaceName, () => {});
		}
		void plain;
	});
});
