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
		this.#renumber(this.#stackingOrder());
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
		const others = this.#stackingOrder().filter((candidate) => candidate.id !== instanceId);
		this.#renumber([...others, moduleWindow]);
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

	// Until the workspace is measured there is nothing to stay inside of.
	#fit(rect: Rect): Rect {
		const { width, height } = this.viewport;
		return width > 0 && height > 0 ? fitInside(rect, this.viewport) : rect;
	}
}
