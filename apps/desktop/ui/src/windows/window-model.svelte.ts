import { commands, type ModuleInstance } from '../lib/bindings';
import { fitInside, type Rect, type Size } from './geometry';

export class WindowModel {
	windows = $state<ModuleInstance[]>([]);
	viewport = $state<Size>({ width: 0, height: 0 });
	frontId = $derived(
		this.windows.reduce<ModuleInstance | undefined>(
			(front, candidate) => (!front || candidate.zIndex >= front.zIndex ? candidate : front),
			undefined
		)?.id
	);

	async load() {
		const layout = await commands.layoutActive();
		this.windows = layout?.instances ?? [];
	}

	rectOf({ x, y, width, height }: Rect): Rect {
		return this.#fit({ x, y, width, height });
	}

	moveBy(instanceId: string, dx: number, dy: number) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow) return;
		const { x, y, width, height } = this.rectOf(moduleWindow);
		Object.assign(moduleWindow, this.#fit({ x: x + dx, y: y + dy, width, height }));
	}

	resizeBy(instanceId: string, delta: Rect) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow) return;
		const { x, y, width, height } = this.rectOf(moduleWindow);
		Object.assign(
			moduleWindow,
			this.#fit({
				x: x + delta.x,
				y: y + delta.y,
				width: width + delta.width,
				height: height + delta.height
			})
		);
	}

	saveGeometry(instanceId: string) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow) return;
		commands
			.layoutUpdateInstance(instanceId, this.rectOf(moduleWindow))
			.catch((err) => console.warn('cannot save the window geometry', err));
	}

	bringToFront(instanceId: string) {
		const moduleWindow = this.#find(instanceId);
		if (!moduleWindow || this.frontId === instanceId) return;
		const zIndex = Math.max(...this.windows.map((candidate) => candidate.zIndex)) + 1;
		moduleWindow.zIndex = zIndex;
		commands
			.layoutUpdateInstance(instanceId, { zIndex })
			.catch((err) => console.warn('cannot save the window order', err));
	}

	#find(instanceId: string) {
		return this.windows.find((candidate) => candidate.id === instanceId);
	}

	// Until the workspace is measured there is nothing to stay inside of.
	#fit(rect: Rect): Rect {
		const { width, height } = this.viewport;
		return width > 0 && height > 0 ? fitInside(rect, this.viewport) : rect;
	}
}
