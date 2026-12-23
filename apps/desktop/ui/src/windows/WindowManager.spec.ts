import type { ShowToast } from '@streamline/components';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { toStore } from 'svelte/store';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Layout, ModuleInstance } from '../lib/bindings';
import { RESIZE_MARGIN } from './geometry';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import type { WindowGestures } from './interact-window';
import WindowManager from './WindowManager.svelte';
import type { WindowSaves, WindowSettings } from './window-settings';

const { layoutActive, layoutUpdateInstance, settingsSet, gesturesByElement } = vi.hoisted(() => ({
	layoutActive: vi.fn(),
	layoutUpdateInstance: vi.fn(),
	settingsSet: vi.fn(),
	gesturesByElement: new Map<HTMLElement, WindowGestures>()
}));

vi.mock('../lib/bindings', () => ({
	commands: { layoutActive, layoutUpdateInstance, settingsSet }
}));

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

/** The window with this title, or with this name when it has none. */
async function windowTitled(title: string) {
	return screen.findByRole('region', {
		name: (name) => name === title || name.endsWith(`: ${title}`)
	});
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
		settingsSet.mockReset();
		settingsSet.mockResolvedValue(null);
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

		it('shows the name of the module, in the language of the app, before the title of a window', async () => {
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
			expect(screen.getByRole('region', { name: 'Deck: Studio deck' })).toHaveTextContent(
				'Deck: Studio deck'
			);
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

		it('lets the content save what its window shows, and a setting all windows of its module share', async () => {
			activeLayout(instance('a', { moduleId: 'library', settingsJson: '{"sort":"title"}' }));
			const content = createRawSnippet(
				(
					_moduleWindow: () => ModuleInstance,
					_inFocus: () => boolean,
					_showToast: () => ShowToast,
					saves: () => WindowSaves
				) => ({
					render: () => '<div><button>Open Pop</button><button>Stop asking</button></div>',
					setup: (element) => {
						const [open, stop] = element.querySelectorAll('button');
						open.addEventListener('click', () => saves().saveSettings({ folderId: 'pop' }));
						stop.addEventListener('click', () =>
							saves().saveSingletonSetting('library.askBeforeRemovingFromFolder', false)
						);
					}
				})
			);
			render(WindowManager, { content });

			await fireEvent.click(await screen.findByRole('button', { name: 'Open Pop' }));
			await fireEvent.click(screen.getByRole('button', { name: 'Stop asking' }));

			await waitFor(() =>
				expect(layoutUpdateInstance).toHaveBeenCalledExactlyOnceWith('a', {
					settingsJson: '{"sort":"title","folderId":"pop"}'
				})
			);
			expect(settingsSet).toHaveBeenCalledExactlyOnceWith(
				'library.askBeforeRemovingFromFolder',
				false
			);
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
			expect(contentArea.previousElementSibling).toContainElement(
				screen.getByText('Deck: Window a').closest<HTMLElement>('[data-drag-handle]')
			);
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

			const titleBar = (await screen.findByText('Deck: Window a')).closest('[data-drag-handle]');

			expect(titleBar).toBeInTheDocument();
			expect(await windowTitled('Window a')).toContainElement(titleBar as HTMLElement);
		});

		it('leaves the cursor of the title bar to interact.js, so the resize cursor shows at its edges', async () => {
			activeLayout(instance('a'));
			render(WindowManager);

			const titleBar = (await screen.findByText('Deck: Window a')).closest('[data-drag-handle]');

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

	describe('settings', () => {
		const askBeforeRemoving = {
			key: 'askBeforeRemoving',
			label: 'Ask before removing',
			value: true
		};
		const showTips = { key: 'showTips', label: 'Show tips', value: false };
		const ownSettings: WindowSettings = {
			singleton: false,
			settings: [askBeforeRemoving, showTips]
		};
		const settingsOfLibraries = (moduleWindow: ModuleInstance) =>
			moduleWindow.moduleId === 'library' ? ownSettings : undefined;

		const gearOf = async (title: string) =>
			within(await windowTitled(title)).getByRole('button', { name: 'Settings' });

		const openSettingsOf = async (title: string) => {
			await fireEvent.click(await gearOf(title));
			return screen.getByRole('dialog', { name: 'Settings' });
		};

		const savedSettings = (instanceId: string) => {
			const call = layoutUpdateInstance.mock.calls
				.filter(([calledId, patch]) => calledId === instanceId && 'settingsJson' in patch)
				.at(-1);
			return call ? JSON.parse(call[1].settingsJson) : undefined;
		};

		const settingsCalls = () =>
			layoutUpdateInstance.mock.calls.filter(([, patch]) => 'settingsJson' in patch);

		describe('the gear', () => {
			it('shows a gear in the title bar of a window that has settings', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				expect(await gearOf('Window a')).toBeInTheDocument();
			});

			it('shows no gear when the app gives no settings at all', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager);
				await windowTitled('Window a');

				expect(screen.queryByRole('button', { name: 'Settings' })).not.toBeInTheDocument();
			});

			it('shows no gear in a window of a module without settings', async () => {
				activeLayout(instance('a', { moduleId: 'library' }), instance('b', { moduleId: 'deck' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				expect(await gearOf('Window a')).toBeInTheDocument();
				expect(
					within(await windowTitled('Window b')).queryByRole('button', { name: 'Settings' })
				).not.toBeInTheDocument();
			});

			it('shows no gear for a module whose list of settings is empty', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: () => ({ singleton: false, settings: [] }) });
				await windowTitled('Window a');

				expect(screen.queryByRole('button', { name: 'Settings' })).not.toBeInTheDocument();
			});

			it('keeps the gear out of the part of the title bar that drags the window', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const gear = await gearOf('Window a');

				expect(gear.closest('[data-drag-handle]')).toBeNull();
				expect(screen.getByText('Library: Window a').closest('[data-drag-handle]')).not.toBeNull();
			});

			it('keeps the gear clear of the margin at the right edge where a resize starts', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const holder = (await gearOf('Window a')).parentElement;

				const [, spacingSteps] = /(?:^|\s)pr-(\d+)(?:\s|$)/.exec(holder?.className ?? '') ?? [];
				const windowBorder = 1;
				const tailwindSpacingStep = 4;
				expect(windowBorder + Number(spacingSteps) * tailwindSpacingStep).toBeGreaterThanOrEqual(
					RESIZE_MARGIN
				);
			});

			it('lets a click on the gear neither move nor save the window', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				await fireEvent.click(await gearOf('Window a'));

				expect(await windowTitled('Window a')).toHaveStyle({ left: '100px', top: '50px' });
				expect(layoutUpdateInstance).not.toHaveBeenCalled();
			});

			it('gives the title bar the same height with and without the gear, and keeps the title at the left', async () => {
				activeLayout(instance('a', { moduleId: 'library' }), instance('b', { moduleId: 'deck' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const titleBarOf = async (title: string) =>
					(await windowTitled(title)).querySelector('[data-drag-handle]')?.parentElement;
				const withGear = await titleBarOf('Window a');
				const withoutGear = await titleBarOf('Window b');

				expect(withGear).toHaveClass('h-8');
				expect(withoutGear).toHaveClass('h-8');
				expect(withGear?.firstElementChild).toHaveAttribute('data-drag-handle');
				expect(withoutGear?.firstElementChild).toHaveAttribute('data-drag-handle');
			});

			it('shows the gear in a window at the smallest size, and opens the dialog from it', async () => {
				activeLayout(instance('a', { moduleId: 'library', width: 200, height: 150 }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const dialog = await openSettingsOf('Window a');

				expect(dialog).toBeVisible();
				expect(dialog).toHaveTextContent('Ask before removing');
			});
		});

		describe('the dialog', () => {
			it('opens over the whole app, outside the window, so a small window does not clip it', async () => {
				activeLayout(instance('a', { moduleId: 'library', width: 200, height: 150 }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const dialog = await openSettingsOf('Window a');

				expect(dialog.closest('section')).toBeNull();
				expect(dialog.closest('[data-modal]')).toHaveClass('fixed', 'inset-0', 'items-center');
			});

			it('names the window it was opened from', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });

				expect(await openSettingsOf('Window b')).toHaveTextContent('Window b');
			});

			it('closes with the close button, and puts focus back on the gear', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });
				const gear = await gearOf('Window a');
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(gear).toHaveFocus();
			});

			it('closes with Escape, and puts focus back on the gear', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });
				const gear = await gearOf('Window a');
				await openSettingsOf('Window a');

				await fireEvent.keyDown(window, { key: 'Escape' });

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(gear).toHaveFocus();
			});

			it('puts focus back on the gear of the window it was opened from', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				const gearOfB = await gearOf('Window b');
				await openSettingsOf('Window b');

				await fireEvent.keyDown(window, { key: 'Escape' });

				expect(gearOfB).toHaveFocus();
			});

			it('closes when the module has no settings any more', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				const { rerender } = render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await rerender({ windowSettings: () => undefined });

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});
		});

		describe('the settings of a window of its own', () => {
			it('shows each switch as the window saved it, and the standard value for the rest', async () => {
				activeLayout(
					instance('a', { moduleId: 'library', settingsJson: '{"askBeforeRemoving":false}' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				expect(screen.getByRole('switch', { name: 'Ask before removing' })).not.toBeChecked();
				expect(screen.getByRole('switch', { name: 'Show tips' })).not.toBeChecked();
			});

			it('starts a new window with the standard settings, not those of another window', async () => {
				activeLayout(
					instance('a', { moduleId: 'library', settingsJson: '{"askBeforeRemoving":false}' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window b');

				expect(screen.getByRole('switch', { name: 'Ask before removing' })).toBeChecked();
			});

			it('saves a change in the window it was made in, and in no other window', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Show tips' }));

				expect(savedSettings('a')).toEqual({ showTips: true });
				expect(settingsCalls()).toHaveLength(1);
				expect(settingsSet).not.toHaveBeenCalled();
			});

			it('keeps what the window saved besides the setting, such as its open folder', async () => {
				activeLayout(instance('a', { moduleId: 'library', settingsJson: '{"folderId":"pop"}' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Show tips' }));

				expect(savedSettings('a')).toEqual({ folderId: 'pop', showTips: true });
			});

			it('ends with the switch, the window and the disk saying the same after two saves in a row fail', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				activeLayout(
					instance('a', { moduleId: 'library', settingsJson: '{"askBeforeRemoving":false}' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');
				let failFirstSave: () => void = () => {};
				layoutUpdateInstance.mockImplementationOnce(
					() =>
						new Promise<void>(
							(_resolve, reject) => (failFirstSave = () => reject(new Error('no IPC')))
						)
				);
				layoutUpdateInstance.mockRejectedValueOnce(new Error('no IPC'));
				const askSwitch = screen.getByRole('switch', { name: 'Ask before removing' });

				await fireEvent.click(askSwitch);
				await fireEvent.click(askSwitch);
				failFirstSave();
				await waitFor(() => expect(layoutUpdateInstance).toHaveBeenCalledTimes(2));
				await new Promise((resolve) => setTimeout(resolve, 0));

				expect(askSwitch).not.toBeChecked();
				expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting");
				expect(JSON.parse(layoutUpdateInstance.mock.calls[1][1].settingsJson)).toEqual({
					askBeforeRemoving: false
				});
			});

			it('puts the switch back and says so when the save fails', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');
				layoutUpdateInstance.mockRejectedValue(new Error('no IPC'));

				await fireEvent.click(screen.getByRole('switch', { name: 'Show tips' }));

				await waitFor(() =>
					expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting")
				);
				expect(screen.getByRole('switch', { name: 'Show tips' })).not.toBeChecked();
			});
		});

		describe('the settings of a singleton', () => {
			const singletonSettings: WindowSettings = {
				singleton: true,
				settings: [{ key: 'ui.snapWindows', label: 'Snap windows', value: true }]
			};

			it('saves a change once for the module, through the app settings, and not in the window', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));

				expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', false);
				expect(settingsCalls()).toHaveLength(0);
			});

			it('shows the value the app gives, whatever the window saved', async () => {
				activeLayout(
					instance('a', { moduleId: 'library', settingsJson: '{"ui.snapWindows":false}' })
				);
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
			});

			it('follows the app when the value changes while the dialog is open', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				const { rerender } = render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				await rerender({
					windowSettings: () => ({
						singleton: true,
						settings: [{ key: 'ui.snapWindows', label: 'Snap windows', value: false }]
					})
				});

				expect(screen.getByRole('switch', { name: 'Snap windows' })).not.toBeChecked();
			});

			it('puts the switch back and says so when the save fails', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				settingsSet.mockRejectedValue(new Error('no IPC'));
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));

				await waitFor(() =>
					expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting")
				);
				expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
			});

			it('sends two quick toggles of a setting to Rust one at a time, in the order of the clicks', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');
				let answerFirstSave: () => void = () => {};
				settingsSet.mockImplementationOnce(
					() => new Promise((resolve) => (answerFirstSave = () => resolve(null)))
				);
				const snapSwitch = screen.getByRole('switch', { name: 'Snap windows' });

				await fireEvent.click(snapSwitch);
				await fireEvent.click(snapSwitch);

				expect(settingsSet).toHaveBeenCalledTimes(1);
				expect(snapSwitch).toBeChecked();

				answerFirstSave();
				await waitFor(() => expect(settingsSet).toHaveBeenCalledTimes(2));

				expect(settingsSet.mock.calls).toEqual([
					['ui.snapWindows', false],
					['ui.snapWindows', true]
				]);
				expect(snapSwitch).toBeChecked();
			});

			it('shows the last choice while the app still tells the value of an earlier save', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				const settingsOf = (value: boolean): WindowSettings => ({
					singleton: true,
					settings: [{ key: 'ui.snapWindows', label: 'Snap windows', value }]
				});
				const { rerender } = render(WindowManager, { windowSettings: () => settingsOf(true) });
				await openSettingsOf('Window a');
				let answerSecondSave: () => void = () => {};
				settingsSet.mockResolvedValueOnce(null);
				settingsSet.mockImplementationOnce(
					() => new Promise((resolve) => (answerSecondSave = () => resolve(null)))
				);
				const snapSwitch = screen.getByRole('switch', { name: 'Snap windows' });

				await fireEvent.click(snapSwitch);
				await fireEvent.click(snapSwitch);
				await rerender({ windowSettings: () => settingsOf(false) });

				expect(snapSwitch).toBeChecked();

				answerSecondSave();
				await rerender({ windowSettings: () => settingsOf(true) });
				await new Promise((resolve) => setTimeout(resolve, 0));

				expect(snapSwitch).toBeChecked();
			});

			it('keeps the switch where the last click put it while earlier saves fail, and puts the app value back when the last one fails', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				activeLayout(instance('a', { moduleId: 'library' }));
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');
				const failures: Array<() => void> = [];
				for (let heldSave = 0; heldSave < 2; heldSave++) {
					settingsSet.mockImplementationOnce(
						() =>
							new Promise((_resolve, reject) => failures.push(() => reject(new Error('no IPC'))))
					);
				}
				settingsSet.mockRejectedValueOnce(new Error('no IPC'));
				const snapSwitch = screen.getByRole('switch', { name: 'Snap windows' });

				await fireEvent.click(snapSwitch);
				await fireEvent.click(snapSwitch);
				await fireEvent.click(snapSwitch);
				failures[0]();
				await waitFor(() => expect(settingsSet).toHaveBeenCalledTimes(2));
				await new Promise((resolve) => setTimeout(resolve, 0));

				expect(snapSwitch).not.toBeChecked();

				failures[1]();
				await waitFor(() => expect(settingsSet).toHaveBeenCalledTimes(3));
				await new Promise((resolve) => setTimeout(resolve, 0));

				expect(snapSwitch).toBeChecked();
				expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting");
			});

			it('forgets what was chosen when the dialog is opened again, so a change made elsewhere shows', async () => {
				activeLayout(instance('a', { moduleId: 'library' }));
				const settingsOf = (value: boolean): WindowSettings => ({
					singleton: true,
					settings: [{ key: 'ui.snapWindows', label: 'Snap windows', value }]
				});
				const { rerender } = render(WindowManager, { windowSettings: () => settingsOf(true) });
				await openSettingsOf('Window a');
				await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));
				await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

				await rerender({ windowSettings: () => settingsOf(true) });
				await openSettingsOf('Window a');

				expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
			});

			it('shows no apply buttons, also with several windows', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				expect(screen.queryByRole('button', { name: /apply/i })).not.toBeInTheDocument();
			});
		});

		describe('applying to the windows of the same type', () => {
			it('shows no apply buttons for the only window of its type', async () => {
				activeLayout(instance('a', { moduleId: 'library' }), instance('b', { moduleId: 'deck' }));
				render(WindowManager, {
					windowSettings: () => ownSettings
				});
				await openSettingsOf('Window a');

				expect(screen.queryByRole('button', { name: /apply/i })).not.toBeInTheDocument();
			});

			it('shows the apply buttons when another window of the type is open', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				expect(
					screen.getAllByRole('button', { name: 'Apply to all windows of this type' })
				).toHaveLength(2);
				expect(
					screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
				).toBeInTheDocument();
			});

			it('applies one setting to the other windows of the type and to no others', async () => {
				const sameTypeSettings = (moduleWindow: ModuleInstance) =>
					moduleWindow.moduleId === 'library' || moduleWindow.moduleId === 'queue'
						? ownSettings
						: undefined;
				activeLayout(
					instance('a', { moduleId: 'library', settingsJson: '{"askBeforeRemoving":false}' }),
					instance('b', { moduleId: 'library' }),
					instance('c', { moduleId: 'library' }),
					instance('d', { moduleId: 'queue' }),
					instance('e', { moduleId: 'deck' })
				);
				render(WindowManager, { windowSettings: sameTypeSettings });
				await openSettingsOf('Window a');
				const [applyAskBeforeRemoving] = screen.getAllByRole('button', {
					name: 'Apply to all windows of this type'
				});

				await fireEvent.click(applyAskBeforeRemoving);

				expect(savedSettings('b')).toEqual({ askBeforeRemoving: false });
				expect(savedSettings('c')).toEqual({ askBeforeRemoving: false });
				expect(settingsCalls().map(([instanceId]) => instanceId)).toEqual(['b', 'c']);
			});

			it('applies every setting of the window, also those it only has as the standard', async () => {
				activeLayout(
					instance('a', { moduleId: 'library', settingsJson: '{"showTips":true}' }),
					instance('b', { moduleId: 'library', settingsJson: '{"askBeforeRemoving":false}' }),
					instance('c', { moduleId: 'deck' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await fireEvent.click(
					screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
				);

				expect(savedSettings('b')).toEqual({ askBeforeRemoving: true, showTips: true });
				expect(settingsCalls().map(([instanceId]) => instanceId)).toEqual(['b']);
			});

			it('keeps what each window shows, such as its open folder', async () => {
				activeLayout(
					instance('a', {
						moduleId: 'library',
						settingsJson: '{"folderId":"pop","showTips":true}'
					}),
					instance('b', { moduleId: 'library', settingsJson: '{"folderId":"rock","search":"x"}' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await fireEvent.click(
					screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
				);

				expect(savedSettings('b')).toEqual({
					folderId: 'rock',
					search: 'x',
					askBeforeRemoving: true,
					showTips: true
				});
			});

			it('leaves the window it was opened from alone', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await fireEvent.click(
					screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
				);

				expect(savedSettings('a')).toBeUndefined();
			});

			it('applies what the switch shows, also while an earlier save of it waits for its answer', async () => {
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');
				let answerFirstSave: () => void = () => {};
				layoutUpdateInstance.mockImplementationOnce(
					() => new Promise<void>((resolve) => (answerFirstSave = resolve))
				);
				const askSwitch = screen.getByRole('switch', { name: 'Ask before removing' });

				await fireEvent.click(askSwitch);
				await fireEvent.click(askSwitch);
				expect(askSwitch).toBeChecked();
				const [applyAskBeforeRemoving] = screen.getAllByRole('button', {
					name: 'Apply to all windows of this type'
				});
				await fireEvent.click(applyAskBeforeRemoving);
				answerFirstSave();

				await waitFor(() => expect(savedSettings('b')).toEqual({ askBeforeRemoving: true }));
				await waitFor(() => expect(savedSettings('a')).toEqual({ askBeforeRemoving: true }));
			});

			it('says so when a window cannot be saved, and puts its settings back', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				activeLayout(
					instance('a', { moduleId: 'library' }),
					instance('b', { moduleId: 'library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');
				layoutUpdateInstance.mockRejectedValue(new Error('no IPC'));

				await fireEvent.click(
					screen.getByRole('button', { name: 'Apply all settings to all windows of this type' })
				);

				await waitFor(() =>
					expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting")
				);
				await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
				await openSettingsOf('Window b');
				expect(screen.getByRole('switch', { name: 'Ask before removing' })).toBeChecked();
			});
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

			await fireEvent.pointerDown(screen.getByText('Deck: Window b'));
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
				expect(await withBorder()).toEqual(['Deck: Window a']);
				await fireEvent.pointerDown(screen.getByText('Deck: Window b'));
				expect(await withBorder()).toEqual(['Deck: Window b']);
			});

			it('goes when the pointer goes down on the background, and the window stays in front', async () => {
				await fireEvent.pointerDown(await play('a'));
				expect(await withBorder()).toEqual(['Deck: Window a']);

				await fireEvent.pointerDown(document.body);

				expect(await withBorder()).toEqual([]);
				expect(await windowTitled('Window a')).toHaveStyle({ zIndex: '2' });
			});

			it('stays while a dialog of the app is over the windows', async () => {
				const dialogButton = addOutside('<div data-modal><button>Cancel</button></div>');
				await fireEvent.pointerDown(await play('a'));

				await fireEvent.pointerDown(dialogButton);

				expect(await withBorder()).toEqual(['Deck: Window a']);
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
