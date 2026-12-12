import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Layout, ModuleInstance } from '../lib/bindings';
import type { WindowGestures } from './interact-window';
import WindowManager from './WindowManager.svelte';

const { layoutActive, layoutUpdateInstance, gesturesByElement } = vi.hoisted(() => ({
	layoutActive: vi.fn(),
	layoutUpdateInstance: vi.fn(),
	gesturesByElement: new Map<HTMLElement, WindowGestures>()
}));

vi.mock('../lib/bindings', () => ({ commands: { layoutActive, layoutUpdateInstance } }));

vi.mock('./interact-window', () => ({
	interactWindow: (gestures: WindowGestures) => (element: HTMLElement) => {
		gesturesByElement.set(element, gestures);
		return () => gesturesByElement.delete(element);
	}
}));

const resizeObservers: ResizeObserverCallback[] = [];
const viewport = { width: 1000, height: 600 };

function instance(id: string, overrides: Partial<ModuleInstance> = {}): ModuleInstance {
	return {
		id,
		moduleId: 'deck',
		title: `Window ${id}`,
		x: 100,
		y: 50,
		width: 300,
		height: 200,
		zIndex: 1,
		minimized: false,
		settingsJson: '{}',
		...overrides
	};
}

function activeLayout(...instances: ModuleInstance[]) {
	const layout: Layout = {
		id: 'main',
		name: 'Main',
		isActive: true,
		createdAt: 0,
		updatedAt: 0,
		instances
	};
	layoutActive.mockResolvedValue(layout);
}

async function windowTitled(title: string) {
	return screen.findByRole('region', { name: title });
}

async function gesturesOf(title: string) {
	const gestures = gesturesByElement.get(await windowTitled(title));
	if (!gestures) throw new Error(`no gestures for ${title}`);
	return gestures;
}

describe('WindowManager', () => {
	beforeEach(() => {
		layoutActive.mockReset();
		layoutUpdateInstance.mockReset();
		gesturesByElement.clear();
		viewport.width = 1000;
		viewport.height = 600;
		vi.spyOn(Element.prototype, 'clientWidth', 'get').mockImplementation(() => viewport.width);
		vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(() => viewport.height);
		vi.stubGlobal(
			'ResizeObserver',
			class {
				constructor(callback: ResizeObserverCallback) {
					resizeObservers.push(callback);
				}
				observe() {}
				unobserve() {}
				disconnect() {}
			}
		);
	});

	afterEach(() => {
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	describe('showing the windows', () => {
		it('shows a titled window for each module instance of the active layout', async () => {
			activeLayout(instance('a'), instance('b'));
			render(WindowManager);

			expect(await windowTitled('Window a')).toHaveTextContent('Window a');
			expect(await windowTitled('Window b')).toHaveTextContent('Window b');
		});

		it('shows no window on a first run, when there is no active layout', async () => {
			layoutActive.mockResolvedValue(null);
			render(WindowManager);
			await tick();

			expect(screen.queryAllByRole('region')).toHaveLength(0);
		});

		it('stays empty without throwing when Rust does not answer', async () => {
			layoutActive.mockRejectedValue(new Error('no IPC'));
			const unhandledRejection = vi.fn();
			process.on('unhandledRejection', unhandledRejection);

			render(WindowManager);
			await new Promise((resolve) => setTimeout(resolve, 0));
			process.off('unhandledRejection', unhandledRejection);

			expect(unhandledRejection).not.toHaveBeenCalled();
			expect(screen.queryAllByRole('region')).toHaveLength(0);
		});

		it('puts each window at its saved position and size', async () => {
			activeLayout(instance('a', { x: 40, y: 30, width: 320, height: 240 }));
			render(WindowManager);

			expect(await windowTitled('Window a')).toHaveStyle({
				left: '40px',
				top: '30px',
				width: '320px',
				height: '240px'
			});
		});

		it('stacks the windows by their saved z-index', async () => {
			activeLayout(instance('a', { zIndex: 4 }), instance('b', { zIndex: 9 }));
			render(WindowManager);

			expect(await windowTitled('Window a')).toHaveStyle({ zIndex: '4' });
			expect(await windowTitled('Window b')).toHaveStyle({ zIndex: '9' });
		});

		it('keeps a window that was saved outside the viewport inside it', async () => {
			activeLayout(instance('a', { x: 900, y: 500 }));
			render(WindowManager);

			expect(await windowTitled('Window a')).toHaveStyle({ left: '700px', top: '400px' });
		});

		it('pulls windows back inside when the viewport shrinks', async () => {
			activeLayout(instance('a', { x: 600, y: 300 }));
			const { container } = render(WindowManager);
			const window = await windowTitled('Window a');
			expect(window).toHaveStyle({ left: '600px', top: '300px' });

			viewport.width = 800;
			viewport.height = 400;
			resizeObservers[0](
				[{ target: container.firstElementChild } as ResizeObserverEntry],
				{} as ResizeObserver
			);
			await tick();

			expect(window).toHaveStyle({ left: '500px', top: '200px' });
		});

		it('puts the module content in the window', async () => {
			activeLayout(instance('a', { moduleId: 'queue' }));
			const content = createRawSnippet((moduleWindow: () => ModuleInstance) => ({
				render: () => `<p>content of ${moduleWindow().moduleId}</p>`
			}));
			render(WindowManager, { content });

			expect(await screen.findByText('content of queue')).toBeInTheDocument();
		});
	});

	describe('moving and resizing', () => {
		it('lets the window be dragged by its title bar', async () => {
			activeLayout(instance('a'));
			render(WindowManager);

			const titleBar = (await screen.findByText('Window a')).closest('[data-drag-handle]');

			expect(titleBar).toBeInTheDocument();
			expect(await windowTitled('Window a')).toContainElement(titleBar as HTMLElement);
		});

		it('moves the window along with the drag but saves only when the drag ends', async () => {
			activeLayout(instance('a'));
			render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onMove(30, 20);
			gestures.onMove(5, 5);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '135px', top: '75px' });
			expect(layoutUpdateInstance).not.toHaveBeenCalled();

			gestures.onEnd();

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', {
				x: 135,
				y: 75,
				width: 300,
				height: 200
			});
		});

		it('resizes the window along with the drag but saves only when the drag ends', async () => {
			activeLayout(instance('a'));
			render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onResize({ x: -10, y: 0, width: 10, height: 0 });
			gestures.onResize({ x: 0, y: 0, width: 25, height: 15 });
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({
				left: '90px',
				top: '50px',
				width: '335px',
				height: '215px'
			});
			expect(layoutUpdateInstance).not.toHaveBeenCalled();

			gestures.onEnd();

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', {
				x: 90,
				y: 50,
				width: 335,
				height: 215
			});
		});

		it('does not let a drag take the window out of the viewport', async () => {
			activeLayout(instance('a'));
			render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onMove(5000, -5000);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '700px', top: '0px' });
		});
	});

	describe('z-order and focus', () => {
		beforeEach(() => {
			activeLayout(instance('a', { zIndex: 2 }), instance('b', { zIndex: 5 }));
		});

		it('brings a window to the front when the pointer goes down on it', async () => {
			render(WindowManager);

			await fireEvent.pointerDown(await windowTitled('Window a'));

			expect(await windowTitled('Window a')).toHaveStyle({ zIndex: '6' });
			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', { zIndex: 6 });
		});

		it('brings a window to the front when the pointer goes down in its content', async () => {
			const content = createRawSnippet(() => ({ render: () => '<button>Play</button>' }));
			render(WindowManager, { content });
			await windowTitled('Window a');

			await fireEvent.pointerDown(screen.getAllByRole('button', { name: 'Play' })[0]);

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', { zIndex: 6 });
		});

		it('brings a window to the front when focus moves into it', async () => {
			const content = createRawSnippet(() => ({ render: () => '<button>Play</button>' }));
			render(WindowManager, { content });
			await windowTitled('Window a');

			screen.getAllByRole('button', { name: 'Play' })[0].focus();

			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', { zIndex: 6 });
		});

		it('saves nothing when the window is already in front', async () => {
			render(WindowManager);

			await fireEvent.pointerDown(await windowTitled('Window b'));

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('marks only the front window', async () => {
			render(WindowManager);

			expect(await windowTitled('Window b')).toHaveAttribute('data-front');
			expect(await windowTitled('Window a')).not.toHaveAttribute('data-front');

			await fireEvent.pointerDown(await windowTitled('Window a'));

			expect(await windowTitled('Window a')).toHaveAttribute('data-front');
			expect(await windowTitled('Window b')).not.toHaveAttribute('data-front');
		});
	});
});
