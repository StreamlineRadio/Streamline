import type { ShowToast } from '@streamline/components';
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { toStore } from 'svelte/store';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Layout, ModuleInstance } from '../lib/bindings';
import { overwriteGetLocale } from '../paraglide/runtime.js';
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

const resizeObservations: { callback: ResizeObserverCallback; target: Element }[] = [];
const viewport = { width: 1000, height: 600 };
const noEdges = { left: false, right: false, bottom: false };
const rightEdge = { left: false, right: true, bottom: false };

class ResizeObserverStub {
	callback: ResizeObserverCallback;
	constructor(callback: ResizeObserverCallback) {
		this.callback = callback;
	}
	observe(target: Element) {
		resizeObservations.push({ callback: this.callback, target });
	}
	unobserve() {}
	disconnect() {}
}

function resizeViewport(workspace: Element, width: number, height: number) {
	viewport.width = width;
	viewport.height = height;
	const observation = resizeObservations.filter(({ target }) => target === workspace).at(-1);
	if (!observation) throw new Error('the workspace is not observed');
	observation.callback([{ target: workspace } as ResizeObserverEntry], {} as ResizeObserver);
}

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
		layoutUpdateInstance.mockResolvedValue(undefined);
		gesturesByElement.clear();
		resizeObservations.length = 0;
		viewport.width = 1000;
		viewport.height = 600;
		vi.spyOn(Element.prototype, 'clientWidth', 'get').mockImplementation(() => viewport.width);
		vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(() => viewport.height);
		vi.stubGlobal('ResizeObserver', ResizeObserverStub);
	});

	afterEach(() => {
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
		overwriteGetLocale(() => 'en');
	});

	describe('showing the windows', () => {
		it('shows a titled window for each module instance of the active layout', async () => {
			activeLayout(instance('a'), instance('b'));
			render(WindowManager);

			expect(await windowTitled('Window a')).toHaveTextContent('Window a');
			expect(await windowTitled('Window b')).toHaveTextContent('Window b');
		});

		it('shows the name of the module, in the language of the app, for a window with no title', async () => {
			activeLayout(
				instance('a', { moduleId: 'library', title: '' }),
				instance('b', { moduleId: 'deck', title: 'Studio deck' })
			);
			const english = render(WindowManager);

			expect(await windowTitled('Library')).toHaveTextContent('Library');
			english.unmount();
			overwriteGetLocale(() => 'nl');
			render(WindowManager);

			expect(await windowTitled('Bibliotheek')).toHaveTextContent('Bibliotheek');
			expect(await windowTitled('Studio deck')).toHaveTextContent('Studio deck');
		});

		it('shows no window on a first run, when there is no active layout', async () => {
			layoutActive.mockResolvedValue(null);
			render(WindowManager);
			await tick();

			expect(screen.queryAllByRole('region')).toHaveLength(0);
		});

		it('stays empty and warns in the console when Rust does not answer', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			layoutActive.mockRejectedValue(new Error('no IPC'));
			const unhandledRejection = vi.fn();
			process.on('unhandledRejection', unhandledRejection);

			render(WindowManager);
			await new Promise((resolve) => setTimeout(resolve, 0));
			process.off('unhandledRejection', unhandledRejection);

			expect(unhandledRejection).not.toHaveBeenCalled();
			expect(warn).toHaveBeenCalledWith('cannot load the layout', new Error('no IPC'));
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

		it('stacks the windows in the order of their saved z-index, numbered from 1', async () => {
			activeLayout(instance('a', { zIndex: 9 }), instance('b', { zIndex: 4 }));
			render(WindowManager);

			expect(await windowTitled('Window a')).toHaveStyle({ zIndex: '2' });
			expect(await windowTitled('Window b')).toHaveStyle({ zIndex: '1' });
		});

		it('leaves a window that was saved outside the viewport where it was saved', async () => {
			activeLayout(instance('a', { x: 900, y: 500 }));
			render(WindowManager);

			expect(await windowTitled('Window a')).toHaveStyle({
				left: '900px',
				top: '500px',
				width: '300px',
				height: '200px'
			});
		});

		it('keeps the windows where they are, as big as they are, when the viewport shrinks and grows', async () => {
			activeLayout(instance('a', { x: 600, y: 300 }));
			const { container } = render(WindowManager);
			const windowElement = await windowTitled('Window a');
			const workspace = container.firstElementChild as Element;
			const place = { left: '600px', top: '300px', width: '300px', height: '200px' };
			expect(windowElement).toHaveStyle(place);

			resizeViewport(workspace, 800, 400);
			await tick();

			expect(windowElement).toHaveStyle(place);

			resizeViewport(workspace, 1000, 600);
			await tick();

			expect(windowElement).toHaveStyle(place);
		});

		it('saves nothing when the viewport changes', async () => {
			activeLayout(instance('a', { x: 600, y: 300 }));
			const { container } = render(WindowManager);
			await windowTitled('Window a');
			const workspace = container.firstElementChild as Element;

			resizeViewport(workspace, 800, 400);
			await tick();
			resizeViewport(workspace, 1000, 600);
			await tick();

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('cuts off what falls outside the workspace, with nothing that can scroll to it', async () => {
			activeLayout(instance('a', { x: 900, y: 500 }));
			const { container } = render(WindowManager);
			await windowTitled('Window a');

			expect(container.firstElementChild).toHaveClass('overflow-clip');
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

	describe('the toasts of a module', () => {
		/** A button per window whose module shows a warning in its window, and keeps how to close it. */
		const closers = new Map<string, () => void>();
		const content = createRawSnippet<[ModuleInstance, boolean, ShowToast]>(
			(moduleWindow, _inFocus, showToast) => ({
				render: () => `<button>Warn ${moduleWindow().id}</button>`,
				setup: (button) => {
					button.addEventListener('click', () => {
						const id = moduleWindow().id;
						closers.set(id, showToast()({ kind: 'warning', text: `Careful in ${id}` }));
					});
				}
			})
		);

		beforeEach(() => {
			closers.clear();
			activeLayout(instance('a'), instance('b'));
			render(WindowManager, { content });
		});

		it('shows a toast in the window of the module that showed it, and in no other', async () => {
			await fireEvent.click(await screen.findByRole('button', { name: 'Warn a' }));

			const windowA = await windowTitled('Window a');
			expect(within(windowA).getByRole('alert')).toHaveTextContent('Careful in a');
			expect(within(await windowTitled('Window b')).queryByRole('alert')).toBeNull();
		});

		it('lays the toasts over the content, right below the title bar', async () => {
			await fireEvent.click(await screen.findByRole('button', { name: 'Warn a' }));

			const layer = screen.getByRole('alert').closest('[data-module-toasts]')!;
			const contentArea = layer.parentElement!;
			expect(contentArea).toHaveClass('relative');
			expect(contentArea.previousElementSibling).toHaveAttribute('data-drag-handle');
			expect(contentArea).toContainElement(screen.getByRole('button', { name: 'Warn a' }));
			expect(layer).toHaveClass('absolute', 'inset-0');
		});

		it('closes the toast with the function the module got back', async () => {
			await fireEvent.click(await screen.findByRole('button', { name: 'Warn a' }));

			closers.get('a')!();
			await tick();

			expect(screen.queryByRole('alert')).toBeNull();
		});

		it('closes the toast with its X', async () => {
			await fireEvent.click(await screen.findByRole('button', { name: 'Warn b' }));

			await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));

			expect(screen.queryByRole('alert')).toBeNull();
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

		it('leaves the cursor of the title bar to interact.js, so the resize cursor shows at its edges', async () => {
			activeLayout(instance('a'));
			render(WindowManager);

			const titleBar = (await screen.findByText('Window a')).closest('[data-drag-handle]');

			expect(titleBar).not.toHaveClass('cursor-move');
		});

		it('moves the window along with the drag but saves only when the drag ends', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { snapWindows: false });
			const gestures = await gesturesOf('Window a');

			gestures.onMove(30, 20, false);
			gestures.onMove(5, 5, false);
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
			render(WindowManager, { snapWindows: false });
			const gestures = await gesturesOf('Window a');

			gestures.onResize({ x: -10, y: 0, width: 10, height: 0 }, noEdges, false);
			gestures.onResize({ x: 0, y: 0, width: 25, height: 15 }, noEdges, false);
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

		it('moves a window that sticks out of the viewport along with the pointer, from where it is', async () => {
			activeLayout(instance('a', { x: 900, y: 500 }));
			render(WindowManager, { snapWindows: false });
			const gestures = await gesturesOf('Window a');

			gestures.onMove(-10, -5, false);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '890px', top: '495px' });
		});
	});

	describe('bringing the windows into view', () => {
		it('moves the windows whose title bar is outside the viewport back inside, and saves where they went', async () => {
			activeLayout(
				instance('lost', { x: 600, y: 300, zIndex: 1 }),
				instance('found', { x: 100, y: 50, zIndex: 2 })
			);
			const { container, component } = render(WindowManager);
			await windowTitled('Window lost');
			resizeViewport(container.firstElementChild as Element, 500, 280);
			await tick();

			component.bringWindowsIntoView();
			await tick();

			expect(await windowTitled('Window lost')).toHaveStyle({ left: '200px', top: '80px' });
			expect(await windowTitled('Window found')).toHaveStyle({ left: '100px', top: '50px' });
			expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('lost', {
				x: 200,
				y: 80,
				width: 300,
				height: 200
			});
		});

		it('does nothing when every window can be reached', async () => {
			activeLayout(instance('a'), instance('b', { x: 400, y: 300, zIndex: 2 }));
			const { component } = render(WindowManager);
			await windowTitled('Window a');

			component.bringWindowsIntoView();
			await tick();

			expect(await windowTitled('Window b')).toHaveStyle({ left: '400px', top: '300px' });
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});
	});

	describe('snapping', () => {
		beforeEach(() => {
			activeLayout(instance('a', { x: 100, y: 56 }), instance('b', { x: 500, y: 400 }));
		});

		function guideLines(container: HTMLElement) {
			return [...container.querySelectorAll<HTMLElement>('[data-snap-guide]')];
		}

		it('snaps a dragged window to the edge of another window', async () => {
			render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onMove(97, 0, false);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '200px' });
		});

		it('snaps a resized window to the edge of another window', async () => {
			render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onResize({ x: 0, y: 0, width: 97, height: 0 }, rightEdge, false);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '100px', width: '400px' });
		});

		it('does not snap a dragged window while the bypass key is held', async () => {
			render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onMove(97, 0, true);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '197px' });
		});

		it('does not snap a resized window while the bypass key is held', async () => {
			render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onResize({ x: 0, y: 0, width: 3, height: 0 }, rightEdge, true);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ width: '303px' });
		});

		it('does not snap a dragged window when the snap windows setting is off', async () => {
			render(WindowManager, { snapWindows: false });
			const gestures = await gesturesOf('Window a');

			gestures.onMove(97, 0, false);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '197px' });
		});

		it('does not snap a resized window when the snap windows setting is off', async () => {
			render(WindowManager, { snapWindows: false });
			const gestures = await gesturesOf('Window a');

			gestures.onResize({ x: 0, y: 0, width: 3, height: 0 }, rightEdge, false);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ width: '303px' });
		});

		it('starts snapping when the setting is switched on during the session', async () => {
			const { rerender } = render(WindowManager, { snapWindows: false });
			const gestures = await gesturesOf('Window a');

			await rerender({ snapWindows: true });
			gestures.onMove(97, 0, false);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '200px' });
		});

		it('shows a guide line along the edge a dragged window snapped to, until the drag ends', async () => {
			const { container } = render(WindowManager);
			const gestures = await gesturesOf('Window a');
			expect(guideLines(container)).toHaveLength(0);

			gestures.onMove(97, 0, false);
			await tick();

			const [guide] = guideLines(container);
			expect(guide).toHaveAttribute('data-snap-guide', 'vertical');
			expect(guide).toHaveStyle({ left: '500px' });

			gestures.onEnd();
			await tick();

			expect(guideLines(container)).toHaveLength(0);
		});

		it('shows a horizontal guide line along the edge a resized window snapped to', async () => {
			const { container } = render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onResize(
				{ x: 0, y: 0, width: 0, height: 141 },
				{ left: false, right: false, bottom: true },
				false
			);
			await tick();

			const [guide] = guideLines(container);
			expect(guide).toHaveAttribute('data-snap-guide', 'horizontal');
			expect(guide).toHaveStyle({ top: '400px' });
		});

		it('shows no guide line while the bypass key is held', async () => {
			const { container } = render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onMove(97, 0, true);
			await tick();

			expect(guideLines(container)).toHaveLength(0);
		});

		it('keeps guide lines out of the way of the pointer and above the windows', async () => {
			const { container } = render(WindowManager);
			const gestures = await gesturesOf('Window a');

			gestures.onMove(97, 0, false);
			await tick();

			const [guide] = guideLines(container);
			expect(guide).toHaveClass('pointer-events-none');
			expect(guide).toHaveAttribute('aria-hidden', 'true');
			expect(Number(guide.style.zIndex)).toBeGreaterThan(2);
		});
	});

	describe('z-order and focus', () => {
		beforeEach(() => {
			activeLayout(instance('a', { zIndex: 1 }), instance('b', { zIndex: 2 }));
		});

		it('brings a window to the front when the pointer goes down on it', async () => {
			render(WindowManager);

			await fireEvent.pointerDown(await windowTitled('Window a'));

			expect(await windowTitled('Window a')).toHaveStyle({ zIndex: '2' });
			expect(await windowTitled('Window b')).toHaveStyle({ zIndex: '1' });
			expect(layoutUpdateInstance).toHaveBeenCalledWith('a', { zIndex: 2 });
			expect(layoutUpdateInstance).toHaveBeenCalledWith('b', { zIndex: 1 });
		});

		it('brings a window to the front when the pointer goes down in its content', async () => {
			const content = createRawSnippet(() => ({ render: () => '<button>Play</button>' }));
			render(WindowManager, { content });
			await windowTitled('Window a');

			await fireEvent.pointerDown(screen.getAllByRole('button', { name: 'Play' })[0]);

			expect(layoutUpdateInstance).toHaveBeenCalledWith('a', { zIndex: 2 });
		});

		it('brings a window to the front when focus moves into it', async () => {
			const content = createRawSnippet(() => ({ render: () => '<button>Play</button>' }));
			render(WindowManager, { content });
			await windowTitled('Window a');

			screen.getAllByRole('button', { name: 'Play' })[0].focus();

			expect(layoutUpdateInstance).toHaveBeenCalledWith('a', { zIndex: 2 });
		});

		it('saves nothing when the window is already in front', async () => {
			render(WindowManager);

			await fireEvent.pointerDown(await windowTitled('Window b'));

			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});
	});

	describe('the window in focus', () => {
		/** Shows per window whether it is told that it is in focus, and holds something to put the focus on. */
		const content = createRawSnippet<[ModuleInstance, boolean]>((moduleWindow, inFocus) => ({
			render: () => `<button>Play ${moduleWindow().id}</button>`,
			setup: (element) =>
				toStore(inFocus).subscribe((value) => element.setAttribute('data-in-focus', String(value)))
		}));
		const play = (id: string) => screen.findByRole('button', { name: `Play ${id}` });
		const inFocus = async () => {
			await tick();
			return screen
				.getAllByRole('button', { name: /^Play/ })
				.filter((button) => button.dataset.inFocus === 'true')
				.map((button) => button.textContent);
		};
		const outside: HTMLElement[] = [];

		/** Something of the app that is not in a module window, such as a switch in the header. */
		function addOutside(html: string) {
			const element = document.createElement('div');
			element.innerHTML = html;
			document.body.append(element);
			outside.push(element);
			return element.querySelector<HTMLElement>('button')!;
		}

		beforeEach(async () => {
			activeLayout(instance('a', { zIndex: 1 }), instance('b', { zIndex: 2 }));
			render(WindowManager, { content });
			await play('a');
		});

		afterEach(() => {
			outside.splice(0).forEach((element) => element.remove());
		});

		it('is none before the user works in one, also not the one in front', async () => {
			expect(await inFocus()).toEqual([]);
		});

		it('is the one the pointer goes down on, anywhere in it, until it goes down on another', async () => {
			await fireEvent.pointerDown(await play('a'));
			expect(await inFocus()).toEqual(['Play a']);

			await fireEvent.pointerDown(screen.getByText('Window b'));
			expect(await inFocus()).toEqual(['Play b']);

			await fireEvent.pointerDown(await windowTitled('Window a'));
			expect(await inFocus()).toEqual(['Play a']);
		});

		it('is the one the keyboard focus moves into', async () => {
			(await play('b')).focus();
			expect(await inFocus()).toEqual(['Play b']);

			(await play('a')).focus();
			expect(await inFocus()).toEqual(['Play a']);
		});

		it('is none when the focus or the pointer goes to a part of the app outside the windows', async () => {
			const headerSwitch = addOutside('<button>Snap windows</button>');
			(await play('a')).focus();

			headerSwitch.focus();
			expect(await inFocus()).toEqual([]);

			await fireEvent.pointerDown(await play('a'));
			await fireEvent.pointerDown(document.body);
			expect(await inFocus()).toEqual([]);
		});

		it('stays the same while a dialog of the app is over the windows', async () => {
			const dialogButton = addOutside('<div data-modal><button>Cancel</button></div>');
			(await play('a')).focus();

			dialogButton.focus();
			await fireEvent.pointerDown(dialogButton);

			expect(await inFocus()).toEqual(['Play a']);
		});

		describe('its border', () => {
			/** The windows that have the border of the window in focus. */
			const withBorder = async () => {
				await tick();
				return screen
					.getAllByRole('region')
					.filter((section) => section.hasAttribute('data-in-focus'))
					.map((section) => section.getAttribute('aria-label'));
			};

			it('is on the window in focus only, also when that is not the one in front', async () => {
				expect(await withBorder()).toEqual([]);

				await fireEvent.pointerDown(await play('a'));
				expect(await withBorder()).toEqual(['Window a']);
				await fireEvent.pointerDown(screen.getByText('Window b'));
				expect(await withBorder()).toEqual(['Window b']);
			});

			it('goes when the pointer goes down on the background, and the window stays in front', async () => {
				await fireEvent.pointerDown(await play('a'));
				expect(await withBorder()).toEqual(['Window a']);

				await fireEvent.pointerDown(document.body);

				expect(await withBorder()).toEqual([]);
				expect(await windowTitled('Window a')).toHaveStyle({ zIndex: '2' });
			});

			it('stays while a dialog of the app is over the windows', async () => {
				const dialogButton = addOutside('<div data-modal><button>Cancel</button></div>');
				await fireEvent.pointerDown(await play('a'));

				await fireEvent.pointerDown(dialogButton);

				expect(await withBorder()).toEqual(['Window a']);
			});

			it('changes only its tone, so nothing moves when it comes and goes', async () => {
				const section = await windowTitled('Window a');
				const classes = section.getAttribute('class');

				await fireEvent.pointerDown(await play('a'));
				expect(section).toHaveClass('border', 'data-in-focus:border-secondary-600');
				expect(section.getAttribute('class')).toBe(classes);
			});
		});

		it('stays the same when the app loses the focus to another app', async () => {
			const playA = await play('a');
			playA.focus();

			await fireEvent.focusOut(playA);
			await fireEvent.blur(window);

			expect(await inFocus()).toEqual(['Play a']);
		});
	});
});
