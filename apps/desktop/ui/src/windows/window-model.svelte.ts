import { SvelteMap } from 'svelte/reactivity';
import {
	commands,
	type LayoutSummary,
	type ModuleInstance,
	type SettingKey
} from '../lib/bindings';
import { freeSpot } from './free-spot';
import {
	isReachable,
	MINIMIZED_HEIGHT,
	MINIMUM_WINDOW_SIZE,
	moveInside,
	type Rect,
	type Size
} from './geometry';
import { snapMove, snapResize, type Guide, type ResizeEdges, type Snapped } from './snap';
import {
	parseSettings,
	savedValue,
	SettingsSaves,
	type SettingValue,
	type WindowSetting
} from './window-settings';

/** How long the windows of another layout may wait until they are ready. */
const READY_WITHIN_MS = 1_000;

/** Waits until `condition`, which reads state, is true, or until the time is over. */
async function waitUntil(condition: () => boolean, timeoutMs: number) {
	let timer: ReturnType<typeof setTimeout> | undefined;
	let stop: (() => void) | undefined;
	await new Promise<void>((resolve) => {
		timer = setTimeout(resolve, timeoutMs);
		stop = $effect.root(() => {
			$effect(() => {
				if (condition()) resolve();
			});
		});
	});
	clearTimeout(timer);
	stop?.();
}

export class WindowModel {
	windows = $state<ModuleInstance[]>([]);
	/** All layouts, in the order in which they were made. */
	layouts = $state<LayoutSummary[]>([]);
	/** The windows on screen. Those of a module that is off or hidden are away, and keep their place. */
	shown = $derived(this.windows.filter((moduleWindow) => this.#isShown(moduleWindow)));
	viewport = $state<Size>({ width: 0, height: 0 });
	guides = $state<Guide[]>([]);
	// Snapping shows the window somewhere else than the pointer took it. Following the pointer from
	// the snapped position instead would never let the window go again.
	#pointer?: { instanceId: string; rect: Rect };
	#isShown: (moduleWindow: ModuleInstance) => boolean;
	#isReady: (moduleWindow: ModuleInstance) => boolean;
	/** What the next window to add waits for: the layout that loads, and the window before it. */
	#arriving: Promise<unknown> = Promise.resolve();
	#settingsSaves = new SvelteMap<string, SettingsSaves>();
	#singletonSaves?: SettingsSaves;
	#defaultsSaves = new SvelteMap<string, SettingsSaves>();
	/**
	 * What the user made the default of the settings of each module, as JSON by module id. A
	 * module that has none is not in it.
	 */
	windowDefaults = $state<Record<string, string>>({});
	/**
	 * What the user chose for the settings of a singleton in the dialog, as JSON. It shows over the
	 * values the app tells, which can still be those from before the last answered save.
	 */
	singletonChoicesJson = $state('{}');
	frontId = $derived(
		this.windows.reduce<ModuleInstance | undefined>(
			(front, candidate) => (!front || candidate.zIndex >= front.zIndex ? candidate : front),
			undefined
		)?.id
	);

	/** `isReady` says whether all is there that a window shows in its first frame. */
	constructor(
		isShown: (moduleWindow: ModuleInstance) => boolean = () => true,
		isReady: (moduleWindow: ModuleInstance) => boolean = () => true
	) {
		this.#isShown = isShown;
		this.#isReady = isReady;
	}

	load() {
		return this.#inTurn(() => this.#load());
	}

	/**
	 * Shows the windows of another layout once it has taken over and they are ready. The ones there are
	 * stay until then, and for good when the user says no.
	 */
	switchLayout(layoutId: string) {
		return this.#inTurn(async () => {
			const switched = await commands.layoutSwitch(layoutId).catch((err) => {
				console.warn('cannot switch to the layout', err);
				// Either one can be open now.
				return true;
			});
			if (!switched) return;
			await this.#load((windows) => {
				const areReady = () =>
					windows.every((candidate) => !this.#isShown(candidate) || this.#isReady(candidate));
				return waitUntil(areReady, READY_WITHIN_MS);
			});
		});
	}

	/**
	 * Adds a window of a module in the first free spot, on top, and returns its id. One at a time,
	 * because each one takes a spot that the next can't have.
	 */
	add(moduleId: string, size: Size) {
		return this.#inTurn(() => {
			const taken = this.shown.map((candidate) => this.rectOf(candidate));
			return this.#add(moduleId, { ...freeSpot(size, taken, this.viewport), ...size });
		});
	}

	/**
	 * Brings the front window of the module to the front of all, or adds one in the middle. Gives its
	 * id. In turn, so it finds a window of the module that is still being added.
	 */
	open(moduleId: string, size: Size) {
		return this.#inTurn(async () => {
			const existing = this.#stackingOrder()
				.reverse()
				.find((candidate) => candidate.moduleId === moduleId);
			if (existing) {
				this.bringToFront(existing.id);
				return existing.id;
			}
			const width = Math.min(size.width, this.viewport.width);
			const height = Math.min(size.height, this.viewport.height);
			return this.#add(moduleId, {
				x: Math.round((this.viewport.width - width) / 2),
				y: Math.round((this.viewport.height - height) / 2),
				width,
				height
			});
		});
	}

	async #add(moduleId: string, place: Rect) {
		const added = await commands.layoutAddInstance(moduleId, place);
		this.windows.push(added);
		this.#putOnTop(this.#find(added.id)!);
		return added.id;
	}

	remove(instanceId: string) {
		if (!this.#find(instanceId)) return;
		this.windows = this.windows.filter((candidate) => candidate.id !== instanceId);
		this.#renumber(this.#stackingOrder());
		commands
			.layoutRemoveInstance(instanceId)
			.catch((err) => console.warn('cannot remove the window', err));
	}

	#inTurn<Answer>(work: () => Promise<Answer>) {
		const turn = this.#arriving.then(work);
		this.#arriving = turn.catch(() => {});
		return turn;
	}

	// The windows wait for the defaults, so none shows a standard value that then changes.
	async #load(untilReady?: (windows: ModuleInstance[]) => Promise<void>) {
		const [layout, layouts, defaults] = await Promise.all([
			commands.layoutActive(),
			commands.layoutList().catch((err) => {
				console.warn('cannot load the list of layouts', err);
				return [];
			}),
			commands.windowDefaults().catch((err) => {
				console.warn('cannot load the window defaults', err);
				return {};
			})
		]);
		const windows = layout?.instances ?? [];
		await untilReady?.(windows);
		// The window that is dragged goes away, and nothing else ends that then.
		if (this.#pointer) this.endGesture(this.#pointer.instanceId);
		this.windowDefaults = defaults;
		this.layouts = layouts;
		this.windows = windows;
		this.#renumber(this.#stackingOrder());
	}

	/** What a window takes on screen: of a minimized one only the title bar. */
	rectOf({ x, y, width, height, minimized }: ModuleInstance): Rect {
		return { x, y, width, height: minimized ? MINIMIZED_HEIGHT : height };
	}

	setMinimized(instanceId: string, minimized: boolean) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow) return;
		moduleWindow.minimized = minimized;
		commands
			.layoutUpdateInstance(instanceId, { minimized })
			.catch((err) => console.warn('cannot save that the window is minimized', err));
	}

	/** Without a name a window shows the one of its module, and a Deck gets a letter from Rust. */
	async rename(instanceId: string, name: string) {
		const moduleWindow = this.#find(instanceId);
		const title = name.trim();
		if (!moduleWindow || title === moduleWindow.title) return;
		const before = moduleWindow.title;
		if (title) moduleWindow.title = title;
		try {
			moduleWindow.title = (await commands.layoutRenameInstance(instanceId, title)) ?? before;
		} catch (err) {
			moduleWindow.title = before;
			console.warn('cannot rename the window', err);
		}
	}

	moveBy(instanceId: string, dx: number, dy: number, snapping = false) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow) return;
		const { x, y, width, height } = this.#pointerRect(moduleWindow);
		const rect = { x: x + dx, y: y + dy, width, height };
		this.#pointer = { instanceId, rect };
		this.#show(
			moduleWindow,
			snapping && this.#measured
				? snapMove(rect, this.#otherRects(instanceId), this.viewport)
				: { rect, guides: [] }
		);
	}

	resizeBy(instanceId: string, delta: Rect, snapEdges?: ResizeEdges) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow || moduleWindow.minimized) return;
		const { x, y, width, height } = this.#pointerRect(moduleWindow);
		const rect = {
			x: x + delta.x,
			y: y + delta.y,
			width: width + delta.width,
			height: height + delta.height
		};
		this.#pointer = { instanceId, rect };
		this.#show(
			moduleWindow,
			snapEdges && this.#measured
				? snapResize(
						rect,
						snapEdges,
						this.#otherRects(instanceId),
						this.viewport,
						MINIMUM_WINDOW_SIZE
					)
				: { rect, guides: [] }
		);
	}

	endGesture(instanceId: string) {
		this.#pointer = undefined;
		this.guides = [];
		this.saveGeometry(instanceId);
	}

	saveGeometry(instanceId: string) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow) return;
		const { x, y, width, height } = moduleWindow;
		commands
			.layoutUpdateInstance(instanceId, { x, y, width, height })
			.catch((err) => console.warn('cannot save the window geometry', err));
	}

	/**
	 * Merges the changes into the settings of each window, so a setting and what the window shows,
	 * such as its open folder, never overwrite each other. The saves of one window go one at a time,
	 * in order. A window whose save fails gets its settings back, and the others keep theirs. The
	 * first failure is thrown.
	 */
	async saveSettings(instanceIds: string[], changes: Record<string, unknown>) {
		const saves = instanceIds.flatMap((instanceId) => {
			const moduleWindow = this.#find(instanceId);
			return moduleWindow ? [this.#saveSettings(moduleWindow, changes)] : [];
		});
		const failed = (await Promise.allSettled(saves)).find((save) => save.status === 'rejected');
		if (failed) throw failed.reason;
	}

	/**
	 * Saves a setting that all windows of a module share, through the app settings. The saves go
	 * one at a time like those of a window, so two quick toggles reach Rust in order.
	 */
	async saveSingletonSetting(key: SettingKey, value: boolean) {
		const saves = (this.#singletonSaves ??= new SettingsSaves(this.singletonChoicesJson));
		try {
			await saves.save(
				{ [key]: value },
				{
					read: () => this.singletonChoicesJson,
					write: (settingsJson) => (this.singletonChoicesJson = settingsJson)
				},
				() => commands.settingsSet(key, value)
			);
		} finally {
			if (saves.idle && this.#singletonSaves === saves) this.#singletonSaves = undefined;
		}
	}

	defaultsOf(moduleId: string) {
		return this.windowDefaults[moduleId] ?? '{}';
	}

	/**
	 * Makes the values the window has of its own for `settings` the default of its module, and
	 * takes them off the window, which then follows the default. A value the window got while the
	 * default was saved stays. With `everyWindow` the other windows of the module lose their own
	 * value of `settings` too, and every window also loses a value that its setting no longer takes,
	 * which a later update of the module could bring back. The default is saved first: when that
	 * fails, no window is reset. A window that cannot be reset gets its value back, the others stay
	 * reset, and the first failure is thrown.
	 */
	async makeDefault(instanceId: string, settings: WindowSetting[], everyWindow: boolean) {
		const source = this.#find(instanceId);
		if (!source) return;
		const keys = settings.map(({ key }) => key);
		const before = parseSettings(source.settingsJson);
		const made: Record<string, SettingValue> = {};
		for (const setting of settings) {
			const value = savedValue(source.settingsJson, setting);
			if (value !== undefined) made[setting.key] = value;
		}
		if (Object.keys(made).length > 0) await this.saveDefaults(source.moduleId, made);
		const resets = (resetKeys: string[]) =>
			Object.fromEntries(resetKeys.map((key) => [key, undefined]));
		const after = parseSettings(source.settingsJson);
		const unchanged = (everyWindow ? keys : Object.keys(made)).filter(
			(key) =>
				Object.hasOwn(after, key) && JSON.stringify(after[key]) === JSON.stringify(before[key])
		);
		const others = this.windows.filter(
			(candidate) =>
				everyWindow &&
				candidate.id !== instanceId &&
				candidate.moduleId === source.moduleId &&
				keys.some((key) => Object.hasOwn(parseSettings(candidate.settingsJson), key))
		);
		const saves = await Promise.allSettled([
			this.saveSettings(unchanged.length > 0 ? [instanceId] : [], resets(unchanged)),
			this.saveSettings(
				others.map(({ id }) => id),
				resets(keys)
			)
		]);
		const failed = saves.find((save) => save.status === 'rejected');
		if (failed) throw failed.reason;
	}

	/** Lets the values of the app show again, as when a dialog opens. A save that waits keeps its own. */
	forgetSingletonChoices() {
		if (!this.#singletonSaves) this.singletonChoicesJson = '{}';
	}

	// A window the user can't take hold of any more is moved back inside. The others stay where they are.
	bringIntoView() {
		if (!this.#measured) return;
		for (const moduleWindow of this.shown) {
			if (isReachable(moduleWindow, this.viewport)) continue;
			const { x, y } = moveInside(this.rectOf(moduleWindow), this.viewport);
			Object.assign(moduleWindow, { x, y });
			this.saveGeometry(moduleWindow.id);
		}
	}

	bringToFront(instanceId: string) {
		const moduleWindow = this.#find(instanceId);
		if (moduleWindow && this.frontId !== instanceId) this.#putOnTop(moduleWindow);
	}

	#putOnTop(moduleWindow: ModuleInstance) {
		const others = this.#stackingOrder().filter((candidate) => candidate.id !== moduleWindow.id);
		this.#renumber([...others, moduleWindow]);
	}

	/**
	 * Merges the changes into the defaults of a module, which are also the only value of a setting
	 * that its windows share, or of a module without one.
	 */
	async saveDefaults(moduleId: string, changes: Record<string, unknown>) {
		let saves = this.#defaultsSaves.get(moduleId);
		if (!saves) {
			saves = new SettingsSaves(this.defaultsOf(moduleId));
			this.#defaultsSaves.set(moduleId, saves);
		}
		try {
			await saves.save(
				changes,
				{
					read: () => this.defaultsOf(moduleId),
					write: (settingsJson) => (this.windowDefaults[moduleId] = settingsJson)
				},
				() => commands.windowDefaultsMerge(moduleId, JSON.stringify(changes))
			);
		} finally {
			if (saves.idle && this.#defaultsSaves.get(moduleId) === saves) {
				this.#defaultsSaves.delete(moduleId);
			}
		}
	}

	async #saveSettings(moduleWindow: ModuleInstance, changes: Record<string, unknown>) {
		let saves = this.#settingsSaves.get(moduleWindow.id);
		if (!saves) {
			saves = new SettingsSaves(moduleWindow.settingsJson);
			this.#settingsSaves.set(moduleWindow.id, saves);
		}
		try {
			await saves.save(
				changes,
				{
					read: () => moduleWindow.settingsJson,
					write: (settingsJson) => (moduleWindow.settingsJson = settingsJson)
				},
				(settingsJson) => commands.layoutUpdateInstance(moduleWindow.id, { settingsJson })
			);
		} finally {
			if (saves.idle && this.#settingsSaves.get(moduleWindow.id) === saves) {
				this.#settingsSaves.delete(moduleWindow.id);
			}
		}
	}

	/** The host has forgotten what the user chose for the module and its windows. */
	forgetSettings(moduleId: string) {
		delete this.windowDefaults[moduleId];
		for (const moduleWindow of this.windows) {
			if (moduleWindow.moduleId === moduleId) moduleWindow.settingsJson = '{}';
		}
	}

	#pointerRect(moduleWindow: ModuleInstance) {
		return this.#pointer?.instanceId === moduleWindow.id
			? this.#pointer.rect
			: this.rectOf(moduleWindow);
	}

	#show(moduleWindow: ModuleInstance, { rect, guides }: Snapped) {
		const height = moduleWindow.minimized ? moduleWindow.height : rect.height;
		Object.assign(moduleWindow, rect, { height });
		this.guides = guides;
	}

	#otherRects(instanceId: string) {
		return this.shown
			.filter((candidate) => candidate.id !== instanceId)
			.map((candidate) => this.rectOf(candidate));
	}

	// A stable sort puts the later window on top when z-indexes are equal, as the browser paints them.
	#stackingOrder() {
		return [...this.windows].sort((first, second) => first.zIndex - second.zIndex);
	}

	// Numbering from 1 keeps z-indexes small, whatever the saved layout held.
	#renumber(stackingOrder: ModuleInstance[]) {
		stackingOrder.forEach((moduleWindow, index) => {
			const zIndex = index + 1;
			if (moduleWindow.zIndex === zIndex) return;
			moduleWindow.zIndex = zIndex;
			commands
				.layoutUpdateInstance(moduleWindow.id, { zIndex })
				.catch((err) => console.warn('cannot save the window order', err));
		});
	}

	#find(instanceId: string) {
		return this.windows.find((candidate) => candidate.id === instanceId);
	}

	// Until the workspace is measured there is nothing to snap to or to bring a window into.
	get #measured() {
		return this.viewport.width > 0 && this.viewport.height > 0;
	}
}
