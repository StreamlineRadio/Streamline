import { SvelteMap } from 'svelte/reactivity';
import { commands, type ModuleInstance } from '../lib/bindings';
import { fitInside, MINIMUM_WINDOW_SIZE, type Rect, type Size } from './geometry';
import { snapMove, snapResize, type Guide, type ResizeEdges, type Snapped } from './snap';
import { mergeSettings, parseSettings } from './window-settings';

/**
 * The saves of one window that have not answered yet. Each save sends all the settings of its
 * window, so they go one at a time, and each sends what the last answered save left on disk plus
 * its own change. A save that fails then never writes a change that an earlier one lost.
 */
interface SettingsSaves {
	lastSave: Promise<unknown>;
	savedJson: string;
	changesInOrder: Record<string, unknown>[];
}

export class WindowModel {
	windows = $state<ModuleInstance[]>([]);
	viewport = $state<Size>({ width: 0, height: 0 });
	guides = $state<Guide[]>([]);
	// Snapping shows the window somewhere else than the pointer took it. Following the pointer from
	// the snapped position instead would never let the window go again.
	#pointer?: { instanceId: string; rect: Rect };
	#settingsSaves = new SvelteMap<string, SettingsSaves>();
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
		return this.#fit({ x, y, width, height });
	}

	moveBy(instanceId: string, dx: number, dy: number, snapping = false) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow) return;
		const { x, y, width, height } = this.#pointerRect(moduleWindow);
		const rect = this.#fit({ x: x + dx, y: y + dy, width, height });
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
		const rect = this.#fit({
			x: x + delta.x,
			y: y + delta.y,
			width: width + delta.width,
			height: height + delta.height
		});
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

	bringToFront(instanceId: string) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow || this.frontId === instanceId) return;
		const others = this.#stackingOrder().filter((candidate) => candidate.id !== instanceId);
		this.#renumber([...others, moduleWindow]);
	}

	// The window shows a change at once. A failed save shows the value on disk again, unless a
	// save that waits has asked for another value of the same setting.
	#saveSettings(moduleWindow: ModuleInstance, changes: Record<string, unknown>) {
		let saves = this.#settingsSaves.get(moduleWindow.id);
		if (!saves) {
			saves = {
				lastSave: Promise.resolve(),
				savedJson: moduleWindow.settingsJson,
				changesInOrder: []
			};
			this.#settingsSaves.set(moduleWindow.id, saves);
		}
		const waiting = saves;
		waiting.changesInOrder.push(changes);
		moduleWindow.settingsJson = mergeSettings(moduleWindow.settingsJson, changes);
		const save = waiting.lastSave.then(() => this.#sendSettings(moduleWindow, waiting, changes));
		waiting.lastSave = save.catch(() => {});
		return save;
	}

	async #sendSettings(
		moduleWindow: ModuleInstance,
		saves: SettingsSaves,
		changes: Record<string, unknown>
	) {
		const settingsJson = mergeSettings(saves.savedJson, changes);
		try {
			await commands.layoutUpdateInstance(moduleWindow.id, { settingsJson });
			saves.savedJson = settingsJson;
		} catch (err) {
			const [, ...laterChanges] = saves.changesInOrder;
			const onDisk = parseSettings(saves.savedJson);
			const lost = Object.keys(changes).filter(
				(key) => !laterChanges.some((later) => key in later)
			);
			moduleWindow.settingsJson = mergeSettings(
				moduleWindow.settingsJson,
				Object.fromEntries(lost.map((key) => [key, onDisk[key]]))
			);
			throw err;
		} finally {
			saves.changesInOrder.shift();
			if (saves.changesInOrder.length === 0) this.#settingsSaves.delete(moduleWindow.id);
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

	// Until the workspace is measured there is nothing to stay inside of or to snap to.
	get #measured() {
		return this.viewport.width > 0 && this.viewport.height > 0;
	}

	#fit(rect: Rect): Rect {
		return this.#measured ? fitInside(rect, this.viewport) : rect;
	}
}
