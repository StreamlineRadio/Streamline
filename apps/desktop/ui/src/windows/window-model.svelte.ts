import { SvelteMap } from 'svelte/reactivity';
import { commands, type ModuleInstance, type SettingKey } from '../lib/bindings';
import { isReachable, MINIMUM_WINDOW_SIZE, moveInside, type Rect, type Size } from './geometry';
import { snapMove, snapResize, type Guide, type ResizeEdges, type Snapped } from './snap';
import { SettingsSaves } from './window-settings';

export class WindowModel {
	windows = $state<ModuleInstance[]>([]);
	viewport = $state<Size>({ width: 0, height: 0 });
	guides = $state<Guide[]>([]);
	// Snapping shows the window somewhere else than the pointer took it. Following the pointer from
	// the snapped position instead would never let the window go again.
	#pointer?: { instanceId: string; rect: Rect };
	#settingsSaves = new SvelteMap<string, SettingsSaves>();
	#singletonSaves?: SettingsSaves;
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

	async load() {
		const layout = await commands.layoutActive();
		this.windows = layout?.instances ?? [];
		this.#renumber(this.#stackingOrder());
	}

	rectOf({ x, y, width, height }: Rect): Rect {
		return { x, y, width, height };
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
		if (!moduleWindow) return;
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
		commands
			.layoutUpdateInstance(instanceId, this.rectOf(moduleWindow))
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

	/** Lets the values of the app show again, as when a dialog opens. A save that waits keeps its own. */
	forgetSingletonChoices() {
		if (!this.#singletonSaves) this.singletonChoicesJson = '{}';
	}

	// A window the user can't take hold of any more is moved back inside. The others stay where they are.
	bringIntoView() {
		if (!this.#measured) return;
		for (const moduleWindow of this.windows) {
			if (isReachable(moduleWindow, this.viewport)) continue;
			Object.assign(moduleWindow, moveInside(this.rectOf(moduleWindow), this.viewport));
			this.saveGeometry(moduleWindow.id);
		}
	}

	bringToFront(instanceId: string) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow || this.frontId === instanceId) return;
		const others = this.#stackingOrder().filter((candidate) => candidate.id !== instanceId);
		this.#renumber([...others, moduleWindow]);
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

	#pointerRect(moduleWindow: ModuleInstance) {
		return this.#pointer?.instanceId === moduleWindow.id
			? this.#pointer.rect
			: this.rectOf(moduleWindow);
	}

	#show(moduleWindow: ModuleInstance, { rect, guides }: Snapped) {
		Object.assign(moduleWindow, rect);
		this.guides = guides;
	}

	#otherRects(instanceId: string) {
		return this.windows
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
