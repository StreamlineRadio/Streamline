import type { ShowToast } from '@streamline/components';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { toStore } from 'svelte/store';
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import type { Layout, ModuleInstance } from '../lib/bindings';
import type { MeterHoles } from '../meters/meter-canvas';
import { RESIZE_MARGIN, type Rect } from './geometry';
import { overwriteGetLocale } from '../paraglide/runtime.js';
import type { interactDialog, WindowGestures } from './interact-window';
import WindowManager from './WindowManager.svelte';
import type { PageSettings, WindowSaves, WindowSetting } from './window-settings';

const {
	layoutActive,
	layoutAddInstance,
	layoutList,
	layoutRemoveInstance,
	layoutRenameInstance,
	layoutSwitch,
	layoutUpdateInstance,
	settingsSet,
	windowDefaults,
	windowDefaultsMerge,
	gesturesByElement,
	dragsBySlot,
	meterCanvas
} = vi.hoisted(() => ({
	layoutActive: vi.fn(),
	layoutAddInstance: vi.fn(),
	layoutList: vi.fn(),
	layoutRemoveInstance: vi.fn(),
	layoutRenameInstance: vi.fn(),
	layoutSwitch: vi.fn(),
	layoutUpdateInstance: vi.fn(),
	settingsSet: vi.fn(),
	windowDefaults: vi.fn(),
	windowDefaultsMerge: vi.fn(),
	gesturesByElement: new Map<HTMLElement, WindowGestures>(),
	dragsBySlot: new Map<HTMLElement, Parameters<typeof interactDialog>[0]>(),
	meterCanvas: { layOut: vi.fn() } as {
		layOut: Mock<() => void>;
		onHoles?: (holes: MeterHoles) => void;
	}
}));

vi.mock('../lib/bindings', () => ({
	commands: {
		layoutActive,
		layoutAddInstance,
		layoutList,
		layoutRemoveInstance,
		layoutRenameInstance,
		layoutSwitch,
		layoutUpdateInstance,
		settingsSet,
		windowDefaults,
		windowDefaultsMerge
	}
}));

vi.mock('../meters/meter-canvas', () => ({
	MeterCanvas: class {
		constructor(onHoles: (holes: MeterHoles) => void) {
			meterCanvas.onHoles = onHoles;
		}
		readonly attach = () => {};
		readonly layOut = meterCanvas.layOut;
	},
	setMeterCanvas: (canvas: unknown) => canvas
}));

vi.mock('./interact-window', () => ({
	interactWindow: (gestures: WindowGestures) => (element: HTMLElement) => {
		gesturesByElement.set(element, gestures);
		return () => gesturesByElement.delete(element);
	},
	interactDialog: (onMove: Parameters<typeof interactDialog>[0]) => (slot: HTMLElement) => {
		dragsBySlot.set(slot, onMove);
		return () => dragsBySlot.delete(slot);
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
		moduleId: 'streamline.deck',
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
		instances,
		routing: { buses: [], nodes: [], edges: [], manualPorts: [] }
	};
	layoutActive.mockResolvedValue(layout);
}

/** The window with this title, or with this name when it has none. */
async function windowTitled(title: string) {
	return screen.findByRole('region', {
		name: (name) => name === title || name.endsWith(`: ${title}`)
	});
}

/** A click with the mouse, which gives the button the focus too. */
async function press(button: HTMLElement) {
	button.focus();
	await fireEvent.click(button);
}

async function gesturesOf(title: string) {
	const gestures = gesturesByElement.get(await windowTitled(title));
	if (!gestures) throw new Error(`no gestures for ${title}`);
	return gestures;
}

describe('WindowManager', () => {
	beforeEach(() => {
		layoutActive.mockReset();
		layoutAddInstance.mockReset();
		layoutList.mockReset();
		layoutList.mockResolvedValue([]);
		layoutRemoveInstance.mockReset();
		layoutRemoveInstance.mockResolvedValue(null);
		layoutRenameInstance.mockReset();
		layoutRenameInstance.mockImplementation(async (_windowId: string, title: string) => title);
		layoutUpdateInstance.mockReset();
		layoutUpdateInstance.mockResolvedValue(undefined);
		settingsSet.mockReset();
		settingsSet.mockResolvedValue(null);
		windowDefaults.mockReset();
		windowDefaults.mockResolvedValue({});
		windowDefaultsMerge.mockReset();
		windowDefaultsMerge.mockResolvedValue(null);
		gesturesByElement.clear();
		dragsBySlot.clear();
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
				instance('a', { moduleId: 'streamline.library', title: '' }),
				instance('b', { moduleId: 'streamline.deck', title: 'Studio deck' })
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
			activeLayout(
				instance('a', { moduleId: 'streamline.library', settingsJson: '{"sort":"title"}' })
			);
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

	describe('the meters of modules, on a canvas behind the windows', () => {
		const HOLE = 'M 250 100 h 12 v 80 h -12 Z';

		/** The window gets a meter at x 250, y 100, which is what `HOLE` is. */
		async function getsMeter(title: string, windowId: string) {
			await windowTitled(title);
			const hole: Rect = { x: 250, y: 100, width: 12, height: 80 };
			meterCanvas.onHoles!(new Map([[windowId, [hole]]]));
			await tick();
		}
		const clipOf = async (title: string) => (await windowTitled(title)).style.clipPath;

		it('show through the background of their window, and through no other part of it', async () => {
			activeLayout(instance('a'));
			render(WindowManager);
			await getsMeter('Window a', 'a');

			const section = await windowTitled('Window a');
			const background = section.querySelector<HTMLElement>(':scope > .bg-primary-900')!;
			expect(background.style.clipPath).toContain(HOLE);
			expect(section).not.toHaveClass('bg-primary-900');
			expect(await clipOf('Window a')).toBe('');
		});

		it('show through the shadow of a window behind that as well', async () => {
			// The first window ends at y 250, and its shadow is over the top of the hole at 280.
			activeLayout(instance('a'), instance('b', { y: 180, zIndex: 2 }));
			render(WindowManager);
			await getsMeter('Window b', 'b');

			expect(await clipOf('Window a')).toContain('M 250 230 h 12 v 80 h -12 Z');
		});

		it('show through the windows behind that, for as long as those are there', async () => {
			activeLayout(
				instance('a'),
				instance('b', { x: 50, zIndex: 2 }),
				instance('c', { x: 600, zIndex: 0 }),
				// Over all of the hole but the first 5 pixels.
				instance('d', { x: 305, height: 300, zIndex: 3 })
			);
			render(WindowManager);
			await getsMeter('Window b', 'b');
			meterCanvas.layOut.mockClear();

			// Window b is 50 more to the left than window a.
			expect(await clipOf('Window a')).toContain('M 200 100 h 5 v 80 h -5 Z');
			expect(await clipOf('Window c')).toBe('');
			expect(await clipOf('Window d')).toBe('');

			(await gesturesOf('Window b')).onMove(0, 30, true);
			await tick();
			expect(await clipOf('Window a')).toContain('M 200 130 h 5 v 80 h -5 Z');
			expect(meterCanvas.layOut).toHaveBeenCalledOnce();
		});

		it('show through a window with two others over it, that have a meter at the same place', async () => {
			activeLayout(instance('a'), instance('b', { zIndex: 2 }), instance('c', { zIndex: 3 }));
			render(WindowManager);
			await windowTitled('Window a');
			const holes: Rect[] = [{ x: 250, y: 100, width: 12, height: 80 }];
			meterCanvas.onHoles!(new Map(['b', 'c'].map((windowId) => [windowId, holes])));
			await tick();

			expect((await clipOf('Window a')).split(HOLE)).toHaveLength(2);
			expect((await clipOf('Window b')).split(HOLE)).toHaveLength(2);
		});

		it('leave every window as it was without any', async () => {
			activeLayout(instance('a'));
			render(WindowManager);

			const section = await windowTitled('Window a');
			expect(section).toHaveClass('bg-primary-900');
			expect(section.style.clipPath).toBe('');
		});
	});

	describe('adding a window', () => {
		const modules = [
			{ id: 'streamline.deck', name: 'Deck', size: { width: 480, height: 208 } },
			{ id: 'com.alice.jingles', name: 'Jingles', size: { width: 200, height: 160 } }
		];

		beforeEach(() => {
			layoutAddInstance.mockImplementation(async (moduleId: string, place: Rect) =>
				instance('new', { moduleId, title: 'New', zIndex: 2, ...place })
			);
		});

		/** Where the logo shows and no window is. */
		async function rightClickOnBackground() {
			const workspace = await screen.findByRole('group', { name: 'Module windows' });
			await fireEvent.contextMenu(workspace, { clientX: 700, clientY: 400 });
			return workspace;
		}
		const textsIn = (name: string) =>
			within(screen.getByRole('menu', { name }))
				.getAllByRole('menuitem')
				.map((item) => item.textContent?.trim());
		const openAddWindow = async () => {
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Add new window' }));
			return screen.findByRole('menu', { name: 'Add new window' });
		};

		it('has one item with a submenu on a right click on the empty background', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { modules });

			await rightClickOnBackground();

			expect(textsIn('Modules')).toEqual(['Add new window']);
			expect(screen.getByRole('menuitem')).toHaveAttribute('aria-haspopup', 'menu');
		});

		it('lists the modules in the submenu, each with a plus', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { modules });
			await rightClickOnBackground();

			const submenu = await openAddWindow();

			expect(textsIn('Add new window')).toEqual(['Deck', 'Jingles']);
			for (const item of within(submenu).getAllByRole('menuitem')) {
				expect(item.querySelector('svg[data-icon="plus"]')).toHaveAttribute('aria-hidden', 'true');
			}
		});

		it('leaves a right click in a window to the window', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { modules });

			await fireEvent.contextMenu(await windowTitled('Window a'));

			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('says so in the submenu when there is no module to add', async () => {
			activeLayout();
			render(WindowManager);
			await rightClickOnBackground();

			await openAddWindow();

			expect(textsIn('Add new window')).toEqual(['There are no modules to add']);
			expect(screen.getByRole('menuitem', { name: 'There are no modules to add' })).toBeDisabled();
		});

		it('puts the new window in the first free spot, with the focus in it, and moves no other', async () => {
			activeLayout(instance('a', { x: 16, y: 16, width: 480, height: 208 }));
			render(WindowManager, { modules });
			const before = (await windowTitled('Window a')).getAttribute('style');
			await rightClickOnBackground();
			await openAddWindow();

			await fireEvent.click(screen.getByRole('menuitem', { name: 'Jingles' }));

			const added = await windowTitled('New');
			expect(added).toHaveStyle({ left: '512px', top: '16px', width: '200px', height: '160px' });
			expect(added).toHaveStyle({ zIndex: 2 });
			await waitFor(() => expect(added).toContainElement(document.activeElement as HTMLElement));
			expect(added).toHaveAttribute('data-in-focus');
			expect((await windowTitled('Window a')).getAttribute('style')).toBe(before);
			expect(screen.queryByRole('menu')).not.toBeInTheDocument();
		});

		it('warns in the console when Rust cannot add it', async () => {
			const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
			layoutAddInstance.mockRejectedValue(new Error('no IPC'));
			activeLayout(instance('a'));
			const { component } = render(WindowManager, { modules });
			await windowTitled('Window a');

			await component.addWindow(modules[0]);

			expect(warn).toHaveBeenCalledOnce();
			expect(screen.getAllByRole('region')).toHaveLength(1);
		});
	});

	describe('closing a window', () => {
		const deckNote = (applies: boolean) => ({ text: 'The deck stops.', applies, stops: true });
		const addable = [{ id: 'streamline.deck', name: 'Deck', size: { width: 480, height: 208 } }];
		const closeButton = (moduleWindow: HTMLElement) =>
			within(moduleWindow).getByRole('button', { name: 'Close window' });
		const question = () => screen.findByRole('dialog', { name: 'Close this window?' });
		const answer = async (name: string) =>
			press(within(await question()).getByRole('button', { name }));
		const dontAskAgain = (dialog: HTMLElement) =>
			within(dialog).queryByRole('checkbox', { name: "Don't ask again" });

		async function askToClose(title: string) {
			await press(closeButton(await windowTitled(title)));
			return question();
		}

		it('has its button clear of the margin at the right edge where a resize starts', async () => {
			activeLayout(instance('a'));
			render(WindowManager);

			const holder = closeButton(await windowTitled('Window a')).parentElement;

			expect(holder?.nextElementSibling).toBeNull();
			const [, spacingSteps] = /(?:^|\s)pr-(\d+)(?:\s|$)/.exec(holder?.className ?? '') ?? [];
			const windowBorder = 1;
			const tailwindSpacingStep = 4;
			expect(windowBorder + Number(spacingSteps) * tailwindSpacingStep).toBeGreaterThanOrEqual(
				RESIZE_MARGIN
			);
		});

		it('asks first, in a dialog of the window, with the focus on Cancel', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { modules: addable });

			const dialog = await askToClose('Window a');

			expect(dialog).toHaveTextContent('Deck: Window a');
			expect(dialog).toHaveTextContent('You can add a new one from the Modules menu.');
			await waitFor(() =>
				expect(within(dialog).getByRole('button', { name: 'Cancel' })).toHaveFocus()
			);
			expect(layoutRemoveInstance).not.toHaveBeenCalled();
		});

		it('does not promise a new one of a module that is not in the menu', async () => {
			activeLayout(instance('a', { moduleId: 'com.alice.gone' }));
			render(WindowManager, { modules: addable });

			const dialog = await askToClose('Window a');

			expect(dialog).toHaveTextContent("you can't add a new one now");
			expect(dialog).not.toHaveTextContent('Modules menu');
		});

		it('takes the window away and leaves the others in their place', async () => {
			activeLayout(instance('a'), instance('b', { x: 500, zIndex: 2 }));
			render(WindowManager);
			const other = await windowTitled('Window b');
			const { left, top, width, height } = other.style;

			await askToClose('Window a');
			await answer('Close window');

			await waitFor(() => expect(screen.getAllByRole('region')).toEqual([other]));
			expect(layoutRemoveInstance).toHaveBeenCalledExactlyOnceWith('a');
			expect(other.style).toMatchObject({ left, top, width, height });
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(settingsSet).not.toHaveBeenCalled();
		});

		it('puts the focus on the workspace and not in another window', async () => {
			activeLayout(instance('a'), instance('b', { x: 500, zIndex: 2 }));
			render(WindowManager);

			await askToClose('Window a');
			await answer('Close window');

			const workspace = await screen.findByRole('group', { name: 'Module windows' });
			await waitFor(() => expect(workspace).toHaveFocus());
			expect(await windowTitled('Window b')).not.toHaveAttribute('data-in-focus');
			workspace.blur();
			expect(workspace).not.toHaveAttribute('tabindex');
		});

		it.each(['Cancel', 'Escape'])(
			'keeps the window with %s, and gives the focus back',
			async (way) => {
				activeLayout(instance('a'));
				render(WindowManager);
				const dialog = await askToClose('Window a');
				await fireEvent.click(dontAskAgain(dialog)!);

				if (way === 'Cancel') await answer('Cancel');
				else await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });

				await waitFor(() => expect(dialog).not.toBeInTheDocument());
				expect(closeButton(await windowTitled('Window a'))).toHaveFocus();
				expect(layoutRemoveInstance).not.toHaveBeenCalled();
				expect(settingsSet).not.toHaveBeenCalled();
			}
		);

		it('turns the question off with "Don\'t ask again"', async () => {
			activeLayout(instance('a'));
			render(WindowManager);

			await fireEvent.click(dontAskAgain(await askToClose('Window a'))!);
			await answer('Close window');

			expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.askBeforeClosingWindow', false);
			expect(layoutRemoveInstance).toHaveBeenCalledExactlyOnceWith('a');
		});

		it('asks nothing while the question is off', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { askBeforeClosing: false, closingNote: () => deckNote(false) });

			await press(closeButton(await windowTitled('Window a')));

			await waitFor(() => expect(screen.queryByRole('region')).not.toBeInTheDocument());
			expect(layoutRemoveInstance).toHaveBeenCalledExactlyOnceWith('a');
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});

		it('always asks for a window that stops something, in red and without the checkbox', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { askBeforeClosing: false, closingNote: () => deckNote(true) });

			const dialog = await askToClose('Window a');

			expect(within(dialog).getByRole('alert')).toHaveTextContent('The deck stops.');
			expect(within(dialog).getByRole('alert')).toHaveClass('text-danger-300');
			expect(dontAskAgain(dialog)?.closest('label')).toHaveClass('invisible');
		});

		it('says it when the window starts something while the question is open, and moves nothing', async () => {
			activeLayout(instance('a'));
			const props = { askBeforeClosing: true, closingNote: () => deckNote(false) };
			const { rerender } = render(WindowManager, props);
			const dialog = await askToClose('Window a');
			const checkbox = dontAskAgain(dialog)!;
			await fireEvent.click(checkbox);
			checkbox.focus();
			expect(within(dialog).getByRole('alert').textContent).toBe('');
			const rows = dialog.querySelectorAll('p, label').length;

			await rerender({ closingNote: () => deckNote(true) });

			expect(within(dialog).getByRole('alert')).toHaveTextContent('The deck stops.');
			expect(dialog.querySelectorAll('p, label')).toHaveLength(rows);
			expect(within(dialog).getByRole('button', { name: 'Cancel' })).toHaveFocus();

			await answer('Close window');

			expect(settingsSet).not.toHaveBeenCalled();
			expect(layoutRemoveInstance).toHaveBeenCalledExactlyOnceWith('a');
		});

		it('says what goes on without the window, with the checkbox', async () => {
			activeLayout(instance('a'));
			const note = { text: 'The stream goes on.', applies: true, stops: false };
			render(WindowManager, { closingNote: () => note });

			const dialog = await askToClose('Window a');

			expect(within(dialog).getByText('The stream goes on.')).not.toHaveClass('text-danger-300');
			expect(within(dialog).queryByRole('alert')).not.toBeInTheDocument();
			expect(dontAskAgain(dialog)?.closest('label')).not.toHaveClass('invisible');
		});

		it('tells whether it is the last window of its module', async () => {
			activeLayout(
				instance('a'),
				instance('b', { x: 500, zIndex: 2 }),
				instance('c', { x: 700, zIndex: 3, moduleId: 'streamline.library' })
			);
			const closingNote = vi.fn(() => undefined);
			render(WindowManager, { closingNote });
			const isLastSaid = (id: string) =>
				(closingNote.mock.calls as unknown as [ModuleInstance, boolean][])
					.filter(([moduleWindow]) => moduleWindow.id === id)
					.at(-1)?.[1];

			await askToClose('Window a');
			expect(isLastSaid('a')).toBe(false);
			await answer('Close window');
			await askToClose('Window b');

			expect(isLastSaid('b')).toBe(true);
		});

		it('forgets the question when the window goes away and comes back', async () => {
			activeLayout(instance('a'));
			const { rerender } = render(WindowManager, { isShown: () => true });
			const dialog = await askToClose('Window a');

			await rerender({ isShown: () => false });
			await rerender({ isShown: () => true });

			expect(dialog).not.toBeInTheDocument();
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
		});
	});

	it('has a red title bar on a window in which someone is live, also while it is minimized', async () => {
		activeLayout(instance('a'), instance('b', { x: 500, zIndex: 2, minimized: true }));
		const titleBar = (moduleWindow: HTMLElement) =>
			moduleWindow.querySelector('[data-drag-handle]')!.parentElement;
		const { rerender } = render(WindowManager, { isLive: () => false });
		const open = await windowTitled('Window a');
		const minimized = await windowTitled('Window b');
		expect(titleBar(open)).not.toHaveClass('bg-danger-700');

		await rerender({ isLive: () => true });

		expect(titleBar(open)).toHaveClass('bg-danger-700');
		expect(titleBar(minimized)).toHaveClass('bg-danger-700');
	});

	describe('renaming a window', () => {
		const titleOf = (moduleWindow: HTMLElement) =>
			moduleWindow.querySelector<HTMLElement>('button[data-drag-handle]')!;
		const field = () => screen.queryByRole<HTMLInputElement>('textbox', { name: 'Window name' });

		async function openField(title = 'Window a') {
			const moduleWindow = await windowTitled(title);
			await fireEvent.dblClick(titleOf(moduleWindow));
			return { moduleWindow, input: field()! };
		}

		beforeEach(() => {
			activeLayout(instance('a'), instance('b', { zIndex: 2, title: '' }));
			vi.spyOn(document, 'hasFocus').mockReturnValue(true);
		});

		it('opens a field with the name on a double click on the title, with all of it selected', async () => {
			render(WindowManager);

			const { input } = await openField();

			expect(input).toHaveValue('Window a');
			expect(input).toHaveFocus();
			expect([input.selectionStart, input.selectionEnd]).toEqual([0, 'Window a'.length]);
		});

		it('opens it with Enter on the title, and not with one click or a key held down', async () => {
			render(WindowManager);
			const title = titleOf(await windowTitled('Window a'));

			await fireEvent.click(title, { detail: 1 });
			expect(field()).toBeNull();
			const isPressed = await fireEvent.keyDown(title, { key: 'Enter', repeat: true });
			expect(isPressed).toBe(false);

			// The browser turns the first Enter on a button into a click without a pointer.
			await fireEvent.click(title, { detail: 0 });
			expect(field()).toHaveFocus();
		});

		it('has the name of the module as the placeholder of a window without a name', async () => {
			render(WindowManager);

			const moduleWindow = (await screen.findAllByRole('region', { name: 'Deck' }))[0];
			await fireEvent.dblClick(titleOf(moduleWindow));

			expect(field()).toHaveValue('');
			expect(field()).toHaveAttribute('placeholder', 'Deck');
		});

		it('gives the window the name with Enter, everywhere, and the focus back to the title', async () => {
			render(WindowManager);
			const { moduleWindow, input } = await openField();

			await fireEvent.input(input, { target: { value: 'Studio' } });
			const goesOn = await fireEvent.keyDown(input, { key: 'Enter' });

			// Or the same Enter would press the title, which has the focus by then, and open the field again.
			expect(goesOn).toBe(false);
			expect(moduleWindow).toHaveAccessibleName('Deck: Studio');
			expect(titleOf(moduleWindow)).toHaveTextContent('Deck: Studio');
			await waitFor(() => expect(titleOf(moduleWindow)).toHaveFocus());
			expect(layoutRenameInstance).toHaveBeenCalledExactlyOnceWith('a', 'Studio');
			expect(field()).toBeNull();
		});

		it('keeps the old name with Escape, and gives the focus back to the title', async () => {
			render(WindowManager);
			const { moduleWindow, input } = await openField();

			await fireEvent.input(input, { target: { value: 'Studio' } });
			await fireEvent.keyDown(input, { key: 'Escape' });

			expect(moduleWindow).toHaveAccessibleName('Deck: Window a');
			await waitFor(() => expect(titleOf(moduleWindow)).toHaveFocus());
			expect(layoutRenameInstance).not.toHaveBeenCalled();
		});

		it('leaves Enter to the input method while a character is composed', async () => {
			render(WindowManager);
			const { input } = await openField();

			await fireEvent.keyDown(input, { key: 'Enter', isComposing: true });

			expect(field()).toBe(input);
		});

		it('gives the window the name when the user goes on elsewhere in the app, and leaves the focus there', async () => {
			render(WindowManager);
			const { moduleWindow, input } = await openField();
			await fireEvent.input(input, { target: { value: 'Studio' } });
			const elsewhere = titleOf((await screen.findAllByRole('region', { name: 'Deck' }))[0]);

			elsewhere.focus();
			await tick();

			expect(moduleWindow).toHaveAccessibleName('Deck: Studio');
			expect(elsewhere).toHaveFocus();
			expect(layoutRenameInstance).toHaveBeenCalledOnce();
		});

		it('leaves the field open when the user goes to another app', async () => {
			render(WindowManager);
			const { input } = await openField();

			vi.mocked(document.hasFocus).mockReturnValue(false);
			await fireEvent.blur(input);

			expect(field()).toBe(input);
			expect(layoutRenameInstance).not.toHaveBeenCalled();
		});

		it('takes the place of the title and moves nothing in the title bar', async () => {
			render(WindowManager);
			const { moduleWindow, input } = await openField();
			const titleBar = input.parentElement!;

			expect(titleBar.firstElementChild).toBe(input);
			expect(titleBar).toHaveClass('h-8');
			expect(input).toHaveClass('min-w-0', 'flex-1', 'h-6');
			await fireEvent.keyDown(input, { key: 'Escape' });
			expect(titleBar.firstElementChild).toBe(titleOf(moduleWindow));
		});
	});

	describe('the whole title', () => {
		const titleOf = (moduleWindow: HTMLElement) =>
			moduleWindow.querySelector<HTMLElement>('button[data-drag-handle]')!;
		const LONG = 'Headphones of the studio on the first floor';
		const HINT = 'Double-click or press Enter to rename';
		const tooltip = () => screen.queryByRole('tooltip');

		/** There is no layout here: a title takes 10 pixels for each character. */
		async function open(place: Partial<ModuleInstance> = {}) {
			const measure = ({ left, top, width, height }: Record<string, number>) =>
				({ left, top, width, height, right: left + width, bottom: top + height }) as DOMRect;
			vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (
				this: Element
			) {
				if (this.matches('[data-title-text]'))
					return measure({
						left: 112,
						top: 50,
						width: this.textContent.trim().length * 10,
						height: 16
					});
				if (this.matches('[role=tooltip]'))
					return measure({ left: 0, top: 0, width: 320, height: 48 });
				return measure({ left: 100, top: place.y ?? 50, width: 200, height: 32 });
			});
			activeLayout(instance('a', { title: LONG, ...place }));
			render(WindowManager);
			const moduleWindow = await screen.findByRole('region', { name: /^Deck/ });
			return { moduleWindow, title: titleOf(moduleWindow) };
		}

		it('shows while the pointer is on one that is cut, with what the title says else', async () => {
			const { moduleWindow, title } = await open();
			const titleBar = title.parentElement!;
			const before = titleBar.className;
			expect(title).toHaveAttribute('title', HINT);

			await fireEvent.pointerEnter(title);

			expect(tooltip()).toHaveTextContent(`Deck: ${LONG} ${HINT}`);
			expect(title).toHaveAccessibleDescription(tooltip()!.textContent.trim());
			expect(title, 'no second one').not.toHaveAttribute('title');
			expect(titleBar.className).toBe(before);
			expect(moduleWindow).toHaveAccessibleName(`Deck: ${LONG}`);
			await fireEvent.pointerLeave(title);
			expect(tooltip()).toBeNull();
			expect(title).toHaveAttribute('title', HINT);
		});

		it('shows for no title that fits', async () => {
			const { title } = await open({ title: 'A' });

			await fireEvent.pointerEnter(title);

			expect(tooltip()).toBeNull();
			expect(title).toHaveAttribute('title', HINT);
		});

		it('shows for a window that is folded too', async () => {
			const { title } = await open({ minimized: true });

			await fireEvent.pointerEnter(title);

			expect(tooltip()).toHaveTextContent(LONG);
		});

		it('shows for the focus of the keyboard, until Escape or until that goes on', async () => {
			const { title } = await open();
			const isFromKeyboard = vi.spyOn(title, 'matches').mockReturnValue(false);
			title.focus();
			await tick();
			expect(tooltip(), 'a click gives the focus too').toBeNull();
			title.blur();

			isFromKeyboard.mockReturnValue(true);
			title.focus();
			await tick();
			expect(tooltip()).toHaveTextContent(LONG);
			await fireEvent.keyDown(title, { key: 'Escape' });
			expect(tooltip()).toBeNull();

			title.blur();
			title.focus();
			await tick();
			expect(tooltip()).toBeInTheDocument();
			title.blur();
			await tick();
			expect(tooltip()).toBeNull();
		});

		it('goes when the user takes hold of the window or renames it, and does not come back', async () => {
			const { title } = await open();

			await fireEvent.pointerEnter(title);
			await fireEvent.pointerDown(title);
			expect(tooltip()).toBeNull();
			await fireEvent.pointerUp(title);

			await fireEvent.pointerEnter(title);
			await fireEvent.dblClick(title);
			expect(tooltip()).toBeNull();
			await fireEvent.keyDown(screen.getByRole('textbox'), { key: 'Escape' });
			expect(tooltip()).toBeNull();
		});

		it('does not show while a button is held, as in a drag that comes back over the title', async () => {
			const { title } = await open();
			await fireEvent.pointerEnter(title);
			expect(tooltip()).toBeInTheDocument();

			for (const letGo of [fireEvent.pointerUp, fireEvent.pointerCancel]) {
				await fireEvent.pointerDown(document.body);
				expect(tooltip()).toBeNull();
				// WebKit says so when the window comes under the pointer again.
				await fireEvent.pointerEnter(title, { buttons: 0 });
				expect(tooltip()).toBeNull();

				await letGo(document.body);
				expect(tooltip()).toBeNull();
				await fireEvent.pointerEnter(title);
				expect(tooltip()).toBeInTheDocument();
			}
		});

		it('goes when the window moves or gets another size, whatever does that', async () => {
			const { moduleWindow, title } = await open();
			const gestures = await gesturesOf(moduleWindow.getAttribute('aria-label')!);
			for (const change of [
				() => gestures.onMove(10, 0, true),
				() =>
					gestures.onResize(
						{ x: 0, y: 0, width: 20, height: 0 },
						{ left: false, right: true, bottom: false },
						true
					)
			]) {
				await fireEvent.pointerEnter(title);
				await tick();
				expect(tooltip()).toBeInTheDocument();
				change();
				await tick();
				expect(tooltip()).toBeNull();
			}
		});

		it('is right below the title, and above it when there is no room below', async () => {
			vi.stubGlobal('innerHeight', 240);
			const { title } = await open();
			await fireEvent.pointerEnter(title);
			expect(tooltip()).toHaveStyle({ left: '100px', top: '82px' });
			cleanup();

			const { title: atTheBottom } = await open({ y: 200 });
			await fireEvent.pointerEnter(atTheBottom);
			expect(tooltip()).toHaveStyle({ left: '100px', top: '152px' });
		});

		it('stays within a small window of the app', async () => {
			vi.stubGlobal('innerWidth', 340);
			const { title } = await open();

			await fireEvent.pointerEnter(title);

			expect(tooltip()).toHaveStyle({ left: '16px' });
		});
	});

	describe('minimizing a window', () => {
		const inFocusOf = new Map<string, () => boolean>();
		const showIn = new Map<string, ShowToast>();
		const content = createRawSnippet<[ModuleInstance, boolean, ShowToast]>(
			(moduleWindow, inFocus, showToast) => ({
				render: () => `<div data-content="${moduleWindow().id}">Content</div>`,
				setup: () => {
					inFocusOf.set(moduleWindow().id, inFocus);
					showIn.set(moduleWindow().id, showToast());
				}
			})
		);
		const button = (moduleWindow: HTMLElement, name: string) =>
			within(moduleWindow).getByRole('button', { name });
		const contentAreaOf = (id: string) =>
			document.querySelector<HTMLElement>(`[data-content="${id}"]`)!.parentElement!;

		beforeEach(() => {
			inFocusOf.clear();
			showIn.clear();
		});

		it('rolls the window up to its title bar in its own place, and back to its size', async () => {
			activeLayout(instance('a'), instance('b', { x: 500, zIndex: 2 }));
			render(WindowManager, { content });
			const moduleWindow = await windowTitled('Window a');
			const other = (await windowTitled('Window b')).getAttribute('style');
			await press(button(moduleWindow, 'Minimize'));

			expect(moduleWindow).toHaveStyle({
				left: '100px',
				top: '50px',
				width: '300px',
				height: '34px'
			});
			expect(layoutUpdateInstance).toHaveBeenCalledWith('a', { minimized: true });
			expect((await windowTitled('Window b')).style.top).toBe('50px');

			const restore = button(moduleWindow, 'Restore');
			expect(restore).toHaveFocus();
			await press(restore);

			expect(moduleWindow).toHaveStyle({ height: '200px' });
			expect(layoutUpdateInstance).toHaveBeenLastCalledWith('a', { minimized: false });
			const { left, top, width, height } = (await windowTitled('Window b')).style;
			expect(other).toContain(`left: ${left}; top: ${top}; width: ${width}; height: ${height}`);
		});

		it('keeps the module as it is, at its full size, and out of reach', async () => {
			activeLayout(instance('a'));
			render(WindowManager, { content });
			const moduleWindow = await windowTitled('Window a');
			const module = contentAreaOf('a').firstElementChild;

			await press(button(moduleWindow, 'Minimize'));

			const contentArea = contentAreaOf('a');
			expect(contentArea.firstElementChild).toBe(module);
			expect(contentArea).toHaveStyle({ height: '166px' });
			expect(contentArea).toHaveClass('invisible', 'shrink-0');
			expect(contentArea.inert).toBe(true);
			expect(moduleWindow).toHaveAttribute('data-in-focus');
			expect(inFocusOf.get('a')!()).toBe(false);

			await press(button(moduleWindow, 'Restore'));

			expect(contentArea.inert).toBe(false);
			expect(contentArea).not.toHaveClass('invisible');
			expect(contentArea.style.height).toBe('');
			expect(inFocusOf.get('a')!()).toBe(true);
		});

		it('starts as it was left', async () => {
			activeLayout(instance('a', { minimized: true }));
			render(WindowManager, { content });

			expect(await windowTitled('Window a')).toHaveStyle({ height: '34px' });
			expect(button(await windowTitled('Window a'), 'Restore')).toBeInTheDocument();
		});

		it('can be moved and not resized', async () => {
			activeLayout(instance('a', { minimized: true }));
			render(WindowManager, { content });

			expect((await gesturesOf('Window a')).resizable).toBe(false);
			await press(button(await windowTitled('Window a'), 'Restore'));
			expect((await gesturesOf('Window a')).resizable).toBe(true);
		});

		it('shows an icon for a problem that comes meanwhile, and shows the problem with a click on it', async () => {
			vi.useFakeTimers({ shouldAdvanceTime: true });
			activeLayout(instance('a', { minimized: true }));
			render(WindowManager, { content });
			const moduleWindow = await windowTitled('Window a');

			showIn.get('a')!({ kind: 'info', text: 'Nothing wrong' });
			await tick();
			expect(within(moduleWindow).queryByRole('button', { name: /hidden problem/ })).toBeNull();
			showIn.get('a')!({ kind: 'error', text: 'Disk is gone' });
			await tick();
			vi.advanceTimersByTime(60_000);
			await tick();

			await press(button(moduleWindow, 'Show the hidden problem'));

			expect(moduleWindow).toHaveStyle({ height: '200px' });
			expect(screen.getByText('Disk is gone')).toBeVisible();
			expect(within(moduleWindow).queryByRole('button', { name: /hidden problem/ })).toBeNull();
			vi.useRealTimers();
		});

		it('can still be closed and renamed', async () => {
			activeLayout(instance('a', { minimized: true }));
			render(WindowManager, { content });
			const moduleWindow = await windowTitled('Window a');

			await fireEvent.dblClick(moduleWindow.querySelector('button[data-drag-handle]')!);
			expect(screen.getByRole('textbox', { name: 'Window name' })).toHaveFocus();
			await press(button(moduleWindow, 'Close window'));

			expect(await screen.findByRole('dialog', { name: 'Close this window?' })).toBeInTheDocument();
		});
	});

	describe('a window that is away', () => {
		const setting: WindowSetting = { key: 'compact', label: 'Compact', value: false };

		it('comes back in its place and its order, and the others stay as they are', async () => {
			activeLayout(
				instance('a', { x: 40, zIndex: 1 }),
				instance('b', { x: 500, moduleId: 'com.alice.jingles', zIndex: 2 })
			);
			const { rerender } = render(WindowManager);
			const staying = await windowTitled('Window a');
			const styles = [staying, await windowTitled('Window b')].map((element) =>
				element.getAttribute('style')
			);

			await rerender({ isShown: ({ moduleId }: ModuleInstance) => moduleId === 'streamline.deck' });
			expect(screen.getAllByRole('region')).toEqual([staying]);
			expect(staying.getAttribute('style')).toBe(styles[0]);
			await rerender({ isShown: () => true });

			expect(await windowTitled('Window a')).toBe(staying);
			expect(staying.getAttribute('style')).toBe(styles[0]);
			expect((await windowTitled('Window b')).getAttribute('style')).toBe(styles[1]);
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('is not snapped to, only the grid is', async () => {
			activeLayout(instance('a', { x: 100, y: 50 }), instance('b', { x: 463, y: 300 }));
			const { rerender } = render(WindowManager);
			const gestures = await gesturesOf('Window a');
			gestures.onMove(57, 0, false);
			await tick();
			expect(await windowTitled('Window a')).toHaveStyle({ left: '163px' });

			await rerender({ isShown: ({ id }: ModuleInstance) => id === 'a' });
			gestures.onMove(0, 0, false);
			await tick();

			expect(await windowTitled('Window a')).toHaveStyle({ left: '160px' });
		});

		it('has closed its settings when it is back', async () => {
			activeLayout(instance('a'));
			const { rerender } = render(WindowManager, { windowSettings: () => [setting] });
			await press(await screen.findByRole('button', { name: 'Settings' }));
			expect(await screen.findByRole('dialog')).toBeInTheDocument();

			await rerender({ isShown: () => false });
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			await rerender({ isShown: () => true });

			const back = await windowTitled('Window a');
			expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			expect(back).not.toHaveAttribute('data-in-focus');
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

	describe('the problems that last in a module window', () => {
		const solvers = new Map<string, () => void>();
		/** Buttons that show a problem that lasts in the window of the module, and solve it. */
		const content = createRawSnippet<[ModuleInstance, boolean, ShowToast]>(
			(moduleWindow, _inFocus, showToast) => ({
				render: () =>
					`<div><button>Break ${moduleWindow().id}</button><button>Break twice ${moduleWindow().id}</button><button>Solve ${moduleWindow().id}</button></div>`,
				setup: (element) => {
					const [breakOnce, breakTwice, solve] = element.querySelectorAll('button');
					const id = moduleWindow().id;
					const show = (text: string) =>
						showToast()({ kind: 'error', text: `${text} in ${id}`, lasting: true });
					breakOnce.addEventListener('click', () => {
						solvers.set(`disk ${id}`, show('Disk is gone'));
					});
					breakTwice.addEventListener('click', () => {
						solvers.set(`list ${id}`, show('List failed'));
					});
					solve.addEventListener('click', () => {
						for (const [key, solved] of solvers) {
							if (key.endsWith(` ${id}`)) solved();
						}
					});
				}
			})
		);
		const ownSettings: WindowSetting[] = [{ key: 'showTips', label: 'Show tips', value: false }];

		const iconOf = async (title: string) =>
			within(await windowTitled(title)).queryByRole('button', {
				name: /^Show the .*hidden problem/
			});
		const hide = (text: string) =>
			within(screen.getByText(text).closest<HTMLElement>('[role="alert"]')!).getByRole('button', {
				name: 'Hide'
			});

		beforeEach(() => {
			solvers.clear();
			activeLayout(instance('a'), instance('b'));
		});

		it('shows a problem as a toast that stays, with an X that says Hide', async () => {
			vi.useFakeTimers({ shouldAdvanceTime: true });
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));

			vi.advanceTimersByTime(24 * 60 * 60 * 1000);
			await tick();

			expect(screen.getByRole('alert')).toHaveTextContent('Disk is gone in a');
			expect(within(screen.getByRole('alert')).getByRole('button', { name: 'Hide' })).toBeVisible();
			vi.useRealTimers();
		});

		it('shows the hidden problem when its icon is clicked, in front of a newer problem that came meanwhile', async () => {
			viewport.height = 120;
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(hide('Disk is gone in a'));
			await fireEvent.click(await screen.findByRole('button', { name: 'Break twice a' }));
			await tick();
			expect(screen.getByRole('alert')).toHaveTextContent('List failed in a');

			await fireEvent.click((await iconOf('Window a'))!);
			await tick();

			expect(screen.getByRole('alert')).toHaveTextContent('Disk is gone in a');
			expect(screen.getByText('+1')).toBeInTheDocument();
			expect(await iconOf('Window a')).toBeNull();
		});

		it('shows as many hidden problems as fit when its icon is clicked, and counts the rest', async () => {
			viewport.height = 120;
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(hide('Disk is gone in a'));
			await fireEvent.click(await screen.findByRole('button', { name: 'Break twice a' }));
			await fireEvent.click(hide('List failed in a'));
			await tick();
			expect(screen.queryByRole('alert')).toBeNull();

			await fireEvent.click((await iconOf('Window a'))!);
			await tick();

			expect(screen.getAllByRole('alert')).toHaveLength(1);
			expect(screen.getByText('+1')).toBeInTheDocument();
		});

		it('brings a problem that is said again to the front while it waits undrawn, so it shows', async () => {
			viewport.height = 120;
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(await screen.findByRole('button', { name: 'Break twice a' }));
			await tick();
			expect(screen.getByRole('alert')).toHaveTextContent('List failed in a');
			expect(screen.getByText('+1')).toBeInTheDocument();

			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await tick();

			expect(screen.getByRole('alert')).toHaveTextContent('Disk is gone in a');
			expect(screen.getByText('+1')).toBeInTheDocument();
		});

		it('has no icon in the title bar while the toast shows', async () => {
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));

			expect(await iconOf('Window a')).toBeNull();
		});

		it('folds the toast into a red icon in the title bar with its X', async () => {
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));

			await fireEvent.click(hide('Disk is gone in a'));
			await tick();

			expect(screen.queryByRole('alert')).toBeNull();
			const icon = (await iconOf('Window a'))!;
			expect(icon).toHaveAccessibleName('Show the hidden problem');
			expect(icon).toHaveClass('bg-danger-700');
			const titleBar = screen
				.getByText('Deck: Window a')
				.closest('[data-drag-handle]')!.parentElement;
			expect(titleBar).toContainElement(icon);
		});

		it('shows the toast again with a click on the icon, and the icon goes', async () => {
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(hide('Disk is gone in a'));

			await fireEvent.click((await iconOf('Window a'))!);

			expect(screen.getByRole('alert')).toHaveTextContent('Disk is gone in a');
			expect(await iconOf('Window a')).toBeNull();
		});

		it('puts two problems of a window behind one icon, and a click shows both', async () => {
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(screen.getByRole('button', { name: 'Break twice a' }));
			await fireEvent.click(hide('List failed in a'));
			await fireEvent.click(hide('Disk is gone in a'));

			const window = await windowTitled('Window a');
			const icons = within(window).getAllByRole('button', { name: /hidden problem/ });
			expect(icons).toHaveLength(1);
			expect(icons[0]).toHaveAccessibleName('Show the 2 hidden problems');
			await fireEvent.click(icons[0]);

			expect(screen.getAllByRole('alert').map((alert) => alert.textContent?.trim())).toEqual(
				expect.arrayContaining([expect.stringContaining('List failed in a')])
			);
			expect(await iconOf('Window a')).toBeNull();
		});

		it('takes the icon away when the problem is solved while it is folded, and shows nothing', async () => {
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(hide('Disk is gone in a'));

			await fireEvent.click(screen.getByRole('button', { name: 'Solve a' }));
			await tick();

			expect(await iconOf('Window a')).toBeNull();
			expect(screen.queryByRole('alert')).toBeNull();
		});

		it('shows a problem that comes back open, also after the earlier one was folded and solved', async () => {
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(hide('Disk is gone in a'));
			await fireEvent.click(screen.getByRole('button', { name: 'Solve a' }));

			await fireEvent.click(screen.getByRole('button', { name: 'Break a' }));

			expect(screen.getByRole('alert')).toHaveTextContent('Disk is gone in a');
			expect(await iconOf('Window a')).toBeNull();
		});

		it('keeps the icon to the window whose problem it is', async () => {
			render(WindowManager, { content });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(hide('Disk is gone in a'));

			expect(await iconOf('Window a')).not.toBeNull();
			expect(await iconOf('Window b')).toBeNull();
		});

		it('puts the icon before the gear, after the title, so the title shortens and the gear stays', async () => {
			render(WindowManager, { content, windowSettings: () => ownSettings });
			await fireEvent.click(await screen.findByRole('button', { name: 'Break a' }));
			await fireEvent.click(hide('Disk is gone in a'));

			const icon = (await iconOf('Window a'))!;
			const gear = within(await windowTitled('Window a')).getByRole('button', { name: 'Settings' });
			const title = screen.getByText('Deck: Window a').closest<HTMLElement>('[data-drag-handle]')!;
			expect(title.compareDocumentPosition(icon)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
			expect(icon.compareDocumentPosition(gear)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
			expect(title).toHaveClass('min-w-0', 'flex-1');
			expect(title.firstElementChild).toHaveClass('truncate');
			expect(icon.closest('.shrink-0')).not.toContainElement(gear);
		});

		it('keeps a countdown from running out behind a dialog of the window, and counts it again once the dialog is gone', async () => {
			vi.useFakeTimers({ shouldAdvanceTime: true });
			const warn = createRawSnippet<[ModuleInstance, boolean, ShowToast]>(
				(_moduleWindow, _inFocus, showToast) => ({
					render: () => '<button>Warn</button>',
					setup: (button) =>
						button.addEventListener('click', () => {
							showToast()({ kind: 'warning', text: 'Careful' });
						})
				})
			);
			render(WindowManager, { content: warn, windowSettings: () => ownSettings });
			await fireEvent.click((await screen.findAllByRole('button', { name: 'Warn' }))[0]);
			await press(within(await windowTitled('Window a')).getByRole('button', { name: 'Settings' }));
			await screen.findByRole('dialog', { name: 'Settings' });

			const windowA = await windowTitled('Window a');
			const careful = () => within(windowA).queryByRole('alert');

			vi.advanceTimersByTime(60_000);
			await tick();
			expect(careful()).toHaveTextContent('Careful');
			await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
			vi.advanceTimersByTime(14_000);
			await tick();
			expect(careful()).toHaveTextContent('Careful');
			vi.advanceTimersByTime(1_500);
			await tick();

			expect(careful()).toBeNull();
			vi.useRealTimers();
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
		const ownSettings: WindowSetting[] = [askBeforeRemoving, showTips];
		const settingsOfLibraries = (moduleWindow: ModuleInstance) =>
			moduleWindow.moduleId === 'streamline.library' ? ownSettings : undefined;

		const gearOf = async (title: string) =>
			within(await windowTitled(title)).getByRole('button', { name: 'Settings' });

		const openSettingsOf = async (title: string) => {
			await press(await gearOf(title));
			return screen.findByRole('dialog', { name: 'Settings' });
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
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				expect(await gearOf('Window a')).toBeInTheDocument();
			});

			it('shows no gear when the app gives no settings at all', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager);
				await windowTitled('Window a');

				expect(screen.queryByRole('button', { name: 'Settings' })).not.toBeInTheDocument();
			});

			it('shows no gear in a window of a module without settings', async () => {
				activeLayout(
					instance('a', { moduleId: 'streamline.library' }),
					instance('b', { moduleId: 'streamline.deck' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });

				expect(await gearOf('Window a')).toBeInTheDocument();
				expect(
					within(await windowTitled('Window b')).queryByRole('button', { name: 'Settings' })
				).not.toBeInTheDocument();
			});

			it('shows no gear for a module whose list of settings is empty', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager, { windowSettings: () => [] });
				await windowTitled('Window a');

				expect(screen.queryByRole('button', { name: 'Settings' })).not.toBeInTheDocument();
			});

			it('keeps the gear out of the part of the title bar that drags the window', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const gear = await gearOf('Window a');

				expect(gear.closest('[data-drag-handle]')).toBeNull();
				expect(screen.getByText('Library: Window a').closest('[data-drag-handle]')).not.toBeNull();
			});

			it('lets a click on the gear neither move nor save the window', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				await fireEvent.click(await gearOf('Window a'));

				expect(await windowTitled('Window a')).toHaveStyle({ left: '100px', top: '50px' });
				expect(layoutUpdateInstance).not.toHaveBeenCalled();
			});

			it('gives the title bar the same height with and without the gear, and keeps the title at the left', async () => {
				activeLayout(
					instance('a', { moduleId: 'streamline.library' }),
					instance('b', { moduleId: 'streamline.deck' })
				);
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
				activeLayout(instance('a', { moduleId: 'streamline.library', width: 200, height: 150 }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const dialog = await openSettingsOf('Window a');

				expect(dialog).toBeVisible();
				expect(dialog).toHaveTextContent('Ask before removing');
			});
		});

		describe('the dialog', () => {
			it('opens in front of the windows, outside its own, so a small window does not clip it', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library', width: 200, height: 150 }));
				render(WindowManager, { windowSettings: settingsOfLibraries });

				const dialog = await openSettingsOf('Window a');

				expect(dialog.closest('section')).toBeNull();
				expect(dialog.closest('[data-dialog-of]')).toHaveAttribute('data-dialog-of', 'a');
			});

			it('names the window it was opened from', async () => {
				activeLayout(
					instance('a', { moduleId: 'streamline.library' }),
					instance('b', { moduleId: 'streamline.library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });

				expect(await openSettingsOf('Window b')).toHaveTextContent('Window b');
			});

			it('closes with the close button, and puts focus back on the gear', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });
				const gear = await gearOf('Window a');
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(gear).toHaveFocus();
			});

			it('closes with Escape, and puts focus back on the gear', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager, { windowSettings: settingsOfLibraries });
				const gear = await gearOf('Window a');
				await openSettingsOf('Window a');

				await fireEvent.keyDown(window, { key: 'Escape' });

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
				expect(gear).toHaveFocus();
			});

			it('puts focus back on the gear of the window it was opened from', async () => {
				activeLayout(
					instance('a', { moduleId: 'streamline.library' }),
					instance('b', { moduleId: 'streamline.library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				const gearOfB = await gearOf('Window b');
				await openSettingsOf('Window b');

				await fireEvent.keyDown(window, { key: 'Escape' });

				expect(gearOfB).toHaveFocus();
			});

			it('closes when the module has no settings any more', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				const { rerender } = render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await rerender({ windowSettings: () => undefined });

				expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
			});
		});

		describe('the settings of a window of its own', () => {
			it('shows each switch as the window saved it, and the standard value for the rest', async () => {
				activeLayout(
					instance('a', {
						moduleId: 'streamline.library',
						settingsJson: '{"askBeforeRemoving":false}'
					})
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				expect(screen.getByRole('switch', { name: 'Ask before removing' })).not.toBeChecked();
				expect(screen.getByRole('switch', { name: 'Show tips' })).not.toBeChecked();
			});

			it('starts a new window with the standard settings, not those of another window', async () => {
				activeLayout(
					instance('a', {
						moduleId: 'streamline.library',
						settingsJson: '{"askBeforeRemoving":false}'
					}),
					instance('b', { moduleId: 'streamline.library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window b');

				expect(screen.getByRole('switch', { name: 'Ask before removing' })).toBeChecked();
			});

			it('saves a change in the window it was made in, and in no other window', async () => {
				activeLayout(
					instance('a', { moduleId: 'streamline.library' }),
					instance('b', { moduleId: 'streamline.library' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Show tips' }));

				expect(savedSettings('a')).toEqual({ showTips: true });
				expect(settingsCalls()).toHaveLength(1);
				expect(settingsSet).not.toHaveBeenCalled();
			});

			it('keeps what the window saved besides the setting, such as its open folder', async () => {
				activeLayout(
					instance('a', { moduleId: 'streamline.library', settingsJson: '{"folderId":"pop"}' })
				);
				render(WindowManager, { windowSettings: settingsOfLibraries });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Show tips' }));

				expect(savedSettings('a')).toEqual({ folderId: 'pop', showTips: true });
			});

			it('ends with the switch, the window and the disk saying the same after two saves in a row fail', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				activeLayout(
					instance('a', {
						moduleId: 'streamline.library',
						settingsJson: '{"askBeforeRemoving":false}'
					})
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
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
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
			const singletonSettings: WindowSetting[] = [
				{ shared: 'app', key: 'ui.snapWindows', label: 'Snap windows', value: true }
			];

			it('saves a change once for the module, through the app settings, and not in the window', async () => {
				activeLayout(
					instance('a', { moduleId: 'streamline.library' }),
					instance('b', { moduleId: 'streamline.library' })
				);
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));

				expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', false);
				expect(settingsCalls()).toHaveLength(0);
			});

			it('shows the value the app gives, whatever the window saved', async () => {
				activeLayout(
					instance('a', {
						moduleId: 'streamline.library',
						settingsJson: '{"ui.snapWindows":false}'
					})
				);
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
			});

			it('follows the app when the value changes while the dialog is open', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				const { rerender } = render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				await rerender({
					windowSettings: () => [
						{ shared: 'app', key: 'ui.snapWindows', label: 'Snap windows', value: false }
					]
				});

				expect(screen.getByRole('switch', { name: 'Snap windows' })).not.toBeChecked();
			});

			it('puts the switch back and says so when the save fails', async () => {
				vi.spyOn(console, 'warn').mockImplementation(() => {});
				settingsSet.mockRejectedValue(new Error('no IPC'));
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));

				await waitFor(() =>
					expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting")
				);
				expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
			});

			it('sends two quick toggles of a setting to Rust one at a time, in the order of the clicks', async () => {
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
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
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				const settingsOf = (value: boolean): WindowSetting[] => [
					{ shared: 'app', key: 'ui.snapWindows', label: 'Snap windows', value }
				];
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
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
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
				activeLayout(instance('a', { moduleId: 'streamline.library' }));
				const settingsOf = (value: boolean): WindowSetting[] => [
					{ shared: 'app', key: 'ui.snapWindows', label: 'Snap windows', value }
				];
				const { rerender } = render(WindowManager, { windowSettings: () => settingsOf(true) });
				await openSettingsOf('Window a');
				await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));
				await fireEvent.click(screen.getByRole('button', { name: 'Close' }));

				await rerender({ windowSettings: () => settingsOf(true) });
				await openSettingsOf('Window a');

				expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
			});

			it('shows no mark, no reset button and neither of the two buttons, also with several windows', async () => {
				activeLayout(
					instance('a', {
						moduleId: 'streamline.library',
						settingsJson: '{"ui.snapWindows":false}'
					}),
					instance('b', { moduleId: 'streamline.library' })
				);
				windowDefaults.mockResolvedValue({ 'streamline.library': '{"ui.snapWindows":false}' });
				render(WindowManager, { windowSettings: () => singletonSettings });
				await openSettingsOf('Window a');

				expect(screen.getByRole('switch', { name: 'Snap windows' })).toBeChecked();
				expect(screen.queryByRole('img', { name: /own value/ })).not.toBeInTheDocument();
				expect(screen.queryByRole('button', { name: /^Reset to default/ })).not.toBeInTheDocument();
				expect(
					screen.queryByRole('button', { name: /default|all windows|apply/i })
				).not.toBeInTheDocument();
			});
		});

		describe('the default of a module and the value of a window', () => {
			const bothWindows = (aSettings = '{}', bSettings = '{}') =>
				activeLayout(
					instance('a', { moduleId: 'streamline.library', settingsJson: aSettings }),
					instance('b', { moduleId: 'streamline.library', settingsJson: bSettings })
				);
			const marks = () => screen.queryAllByRole('img', { name: 'This window has its own value' });
			const resetButton = (label: string) =>
				screen.queryByRole('button', { name: `Reset to default: ${label}` });
			const makeDefault = () =>
				fireEvent.click(screen.getByRole('button', { name: 'Make this the default' }));
			const useForAll = () =>
				fireEvent.click(screen.getByRole('button', { name: 'Use for all windows' }));
			const closeDialog = () => fireEvent.click(screen.getByRole('button', { name: 'Close' }));
			const askSwitch = () => screen.getByRole('switch', { name: 'Ask before removing' });
			const tipsSwitch = () => screen.getByRole('switch', { name: 'Show tips' });

			describe('what a window shows', () => {
				it('shows a window with no value of its own the default of its module, in a layout it was never in', async () => {
					windowDefaults.mockResolvedValue({
						'streamline.library': '{"showTips":true,"askBeforeRemoving":false}'
					});
					bothWindows();
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window b');

					expect(tipsSwitch()).toBeChecked();
					expect(askSwitch()).not.toBeChecked();
					expect(marks()).toHaveLength(0);
				});

				it('shows the value of the window over the default, with a mark and a reset button', async () => {
					windowDefaults.mockResolvedValue({ 'streamline.library': '{"showTips":true}' });
					bothWindows('{"showTips":false}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					expect(tipsSwitch()).not.toBeChecked();
					expect(marks()).toHaveLength(1);
					expect(resetButton('Show tips')).toBeInTheDocument();
					expect(resetButton('Ask before removing')).not.toBeInTheDocument();
				});

				it('keeps the default of a module from the windows of other modules', async () => {
					windowDefaults.mockResolvedValue({ 'streamline.library': '{"showTips":true}' });
					activeLayout(instance('a', { moduleId: 'queue' }));
					render(WindowManager, { windowSettings: () => ownSettings });
					await openSettingsOf('Window a');

					expect(tipsSwitch()).not.toBeChecked();
				});

				it('tells the content of a window the value it shows, as its own value or as the default', async () => {
					windowDefaults.mockResolvedValue({ 'streamline.library': '{"showTips":true}' });
					bothWindows('{"askBeforeRemoving":false}');
					const content = createRawSnippet(
						(
							moduleWindow: () => ModuleInstance,
							_inFocus: () => boolean,
							_showToast: () => ShowToast,
							saves: () => WindowSaves
						) => ({
							render: () =>
								`<p>${moduleWindow().id}: ${saves().settingValue('askBeforeRemoving')}, ${saves().settingValue('showTips')}, ${saves().settingValue('other')}</p>`
						})
					);
					render(WindowManager, { content, windowSettings: settingsOfLibraries });

					expect(await screen.findByText('a: false, true, undefined')).toBeInTheDocument();
					expect(screen.getByText('b: true, true, undefined')).toBeInTheDocument();
				});

				it('gives the content no value for a setting that all windows share', async () => {
					activeLayout(instance('a', { moduleId: 'streamline.library' }));
					const content = createRawSnippet(
						(
							_moduleWindow: () => ModuleInstance,
							_inFocus: () => boolean,
							_showToast: () => ShowToast,
							saves: () => WindowSaves
						) => ({ render: () => `<p>${saves().settingValue('ui.snapWindows')}</p>` })
					);
					render(WindowManager, {
						content,
						windowSettings: () => [
							{ shared: 'app', key: 'ui.snapWindows', label: 'Snap windows', value: true }
						]
					});

					expect(await screen.findByText('undefined')).toBeInTheDocument();
				});
			});

			describe('changing a setting in a window', () => {
				it('gives that window its own value, with a mark and a reset button, and no other window', async () => {
					bothWindows();
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');
					expect(marks()).toHaveLength(0);

					await fireEvent.click(tipsSwitch());

					expect(savedSettings('a')).toEqual({ showTips: true });
					expect(marks()).toHaveLength(1);
					expect(resetButton('Show tips')).toBeInTheDocument();
					expect(windowDefaultsMerge).not.toHaveBeenCalled();
					await closeDialog();
					await openSettingsOf('Window b');
					expect(tipsSwitch()).not.toBeChecked();
					expect(marks()).toHaveLength(0);
				});

				it("counts a value that equals the default as the window's own", async () => {
					windowDefaults.mockResolvedValue({ 'streamline.library': '{"showTips":true}' });
					bothWindows();
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					await fireEvent.click(tipsSwitch());
					await fireEvent.click(tipsSwitch());

					expect(tipsSwitch()).toBeChecked();
					expect(savedSettings('a')).toEqual({ showTips: true });
					expect(marks()).toHaveLength(1);
				});
			});

			describe('going back to the default', () => {
				it('takes the value off the window, which shows the default again, with no mark', async () => {
					windowDefaults.mockResolvedValue({ 'streamline.library': '{"showTips":true}' });
					bothWindows('{"showTips":false,"folderId":"pop"}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					await fireEvent.click(resetButton('Show tips')!);

					expect(savedSettings('a')).toEqual({ folderId: 'pop' });
					expect(tipsSwitch()).toBeChecked();
					expect(marks()).toHaveLength(0);
					expect(resetButton('Show tips')).not.toBeInTheDocument();
					expect(windowDefaultsMerge).not.toHaveBeenCalled();
				});

				it('goes back to the standard value when the module has no default', async () => {
					bothWindows('{"askBeforeRemoving":false}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					await fireEvent.click(resetButton('Ask before removing')!);

					expect(askSwitch()).toBeChecked();
				});

				it('leaves the other windows alone', async () => {
					bothWindows('{"showTips":true}', '{"showTips":true}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					await fireEvent.click(resetButton('Show tips')!);

					expect(settingsCalls().map(([instanceId]) => instanceId)).toEqual(['a']);
				});

				it('puts the value back and says so when the save fails', async () => {
					vi.spyOn(console, 'warn').mockImplementation(() => {});
					bothWindows('{"showTips":true}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');
					layoutUpdateInstance.mockRejectedValue(new Error('no IPC'));

					await fireEvent.click(resetButton('Show tips')!);

					await waitFor(() =>
						expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting")
					);
					expect(tipsSwitch()).toBeChecked();
					expect(marks()).toHaveLength(1);
				});
			});

			describe('making this the default', () => {
				it('is there for the only window of its module, as it counts for new windows too', async () => {
					activeLayout(instance('a', { moduleId: 'streamline.library' }));
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					expect(screen.getByRole('button', { name: 'Make this the default' })).toBeInTheDocument();
					expect(screen.getByRole('button', { name: 'Use for all windows' })).toBeInTheDocument();
					expect(screen.queryByRole('button', { name: /apply/i })).not.toBeInTheDocument();
				});

				it('changes the default and leaves the windows that have their own value as they are', async () => {
					activeLayout(
						instance('a', { moduleId: 'streamline.library', settingsJson: '{"showTips":true}' }),
						instance('b', { moduleId: 'streamline.library', settingsJson: '{"showTips":false}' }),
						instance('c', { moduleId: 'streamline.library' })
					);
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					await makeDefault();

					expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(
						'streamline.library',
						'{"showTips":true}'
					);
					await waitFor(() => expect(savedSettings('a')).toEqual({}));
					expect(settingsCalls().map(([instanceId]) => instanceId)).toEqual(['a']);
					expect(tipsSwitch()).toBeChecked();
					expect(marks()).toHaveLength(0);
					await closeDialog();
					await openSettingsOf('Window b');
					expect(tipsSwitch()).not.toBeChecked();
					expect(marks()).toHaveLength(1);
					await closeDialog();
					await openSettingsOf('Window c');
					expect(tipsSwitch()).toBeChecked();
					expect(marks()).toHaveLength(0);
				});

				it('keeps the defaults the module had for other settings', async () => {
					windowDefaults.mockResolvedValue({ 'streamline.library': '{"askBeforeRemoving":false}' });
					bothWindows('{"showTips":true}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					await makeDefault();

					expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(
						'streamline.library',
						'{"showTips":true}'
					);
				});

				it('says so, and changes nothing, when the default cannot be saved', async () => {
					vi.spyOn(console, 'warn').mockImplementation(() => {});
					bothWindows('{"showTips":true}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');
					windowDefaultsMerge.mockRejectedValue(new Error('no IPC'));

					await makeDefault();

					await waitFor(() =>
						expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting")
					);
					expect(settingsCalls()).toHaveLength(0);
					expect(marks()).toHaveLength(1);
					await closeDialog();
					await openSettingsOf('Window b');
					expect(tipsSwitch()).not.toBeChecked();
				});
			});

			describe('using the values for all windows', () => {
				it('changes the default and resets the windows that have their own value', async () => {
					activeLayout(
						instance('a', { moduleId: 'streamline.library', settingsJson: '{"showTips":true}' }),
						instance('b', { moduleId: 'streamline.library', settingsJson: '{"showTips":false}' }),
						instance('c', { moduleId: 'streamline.library' }),
						instance('d', { moduleId: 'queue', settingsJson: '{"showTips":false}' })
					);
					render(WindowManager, {
						windowSettings: (moduleWindow) =>
							moduleWindow.moduleId === 'streamline.deck' ? undefined : ownSettings
					});
					await openSettingsOf('Window a');

					await useForAll();

					expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(
						'streamline.library',
						'{"showTips":true}'
					);
					await waitFor(() => expect(savedSettings('b')).toEqual({}));
					expect(savedSettings('a')).toEqual({});
					expect(
						settingsCalls()
							.map(([instanceId]) => instanceId)
							.sort()
					).toEqual(['a', 'b']);
					await closeDialog();
					await openSettingsOf('Window b');
					expect(tipsSwitch()).toBeChecked();
					expect(marks()).toHaveLength(0);
					await closeDialog();
					await openSettingsOf('Window d');
					expect(tipsSwitch()).not.toBeChecked();
					expect(marks()).toHaveLength(1);
				});

				it('keeps what a window saved besides its settings, such as its open folder', async () => {
					bothWindows('{"showTips":true}', '{"showTips":false,"folderId":"rock"}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');

					await useForAll();

					await waitFor(() => expect(savedSettings('b')).toEqual({ folderId: 'rock' }));
				});

				it('says so when a window cannot be saved, and leaves that window its own value', async () => {
					vi.spyOn(console, 'warn').mockImplementation(() => {});
					bothWindows('{"showTips":true}', '{"showTips":false}');
					render(WindowManager, { windowSettings: settingsOfLibraries });
					await openSettingsOf('Window a');
					layoutUpdateInstance.mockImplementation(async (instanceId: string) => {
						if (instanceId === 'b') throw new Error('no IPC');
					});

					await useForAll();

					await waitFor(() =>
						expect(screen.getByRole('alert')).toHaveTextContent("Couldn't save the setting")
					);
					await closeDialog();
					await openSettingsOf('Window b');
					expect(tipsSwitch()).not.toBeChecked();
					expect(marks()).toHaveLength(1);
				});
			});

			describe('a module whose windows share one state', () => {
				const shared: WindowSetting[] = [{ ...showTips, shared: 'module' }];

				it('saves a setting once for the module, shows it in every window, and has no buttons', async () => {
					bothWindows('{"showTips":false}');
					render(WindowManager, { windowSettings: () => shared });
					await openSettingsOf('Window a');

					await fireEvent.click(tipsSwitch());

					expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(
						'streamline.library',
						'{"showTips":true}'
					);
					expect(settingsCalls()).toHaveLength(0);
					expect(screen.queryByRole('button', { name: /default|all windows/ })).toBeNull();
					await closeDialog();
					await openSettingsOf('Window b');
					expect(tipsSwitch()).toBeChecked();
				});
			});

			describe('a module that draws a part of the dialog', () => {
				const settingsPage = createRawSnippet<[ModuleInstance, PageSettings]>(
					(moduleWindow, settings) => ({
						render: () =>
							`<p>The page of ${moduleWindow().id}: ${JSON.stringify(settings().values)}</p>`
					})
				);

				it('gets the page of the window that the settings are of', async () => {
					bothWindows('{"showTips":true}');
					render(WindowManager, {
						windowSettings: () => [showTips],
						settingsPageHeight: () => 160,
						settingsPage
					});

					const dialog = await openSettingsOf('Window a');

					expect(dialog).toHaveTextContent('The page of a: {"showTips":true}');
				});

				it('has a gear for a page alone', async () => {
					bothWindows();
					render(WindowManager, { settingsPageHeight: () => 160, settingsPage });

					const dialog = await openSettingsOf('Window b');

					expect(dialog).toHaveTextContent('The page of b: {}');
				});
			});

			describe('a module with shared and window settings', () => {
				const mixed: WindowSetting[] = [
					{ shared: 'app', key: 'ui.snapWindows', label: 'Snap windows', value: true },
					showTips
				];

				it('shows marks, reset buttons and the two buttons for the window settings only', async () => {
					bothWindows('{"showTips":true}');
					render(WindowManager, { windowSettings: () => mixed });
					await openSettingsOf('Window a');

					expect(marks()).toHaveLength(1);
					expect(
						within(screen.getByRole('switch', { name: 'Snap windows' }).closest('li')!).queryByRole(
							'button'
						)
					).not.toBeInTheDocument();
					expect(screen.getByRole('button', { name: 'Make this the default' })).toBeInTheDocument();
				});

				it('saves a shared setting through the app and a window setting in the window', async () => {
					bothWindows();
					render(WindowManager, { windowSettings: () => mixed });
					await openSettingsOf('Window a');

					await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));
					await fireEvent.click(tipsSwitch());

					expect(settingsSet).toHaveBeenCalledExactlyOnceWith('ui.snapWindows', false);
					expect(savedSettings('a')).toEqual({ showTips: true });
				});

				it('makes only the window settings the default', async () => {
					bothWindows('{"showTips":true}');
					render(WindowManager, { windowSettings: () => mixed });
					await openSettingsOf('Window a');
					await fireEvent.click(screen.getByRole('switch', { name: 'Snap windows' }));

					await makeDefault();

					expect(windowDefaultsMerge).toHaveBeenCalledExactlyOnceWith(
						'streamline.library',
						'{"showTips":true}'
					);
				});
			});
		});
	});

	describe('the dialogs of the windows', () => {
		const showTips: WindowSetting = { key: 'showTips', label: 'Show tips', value: false };
		/** Shows whether its window is told that it is in focus. */
		const content = createRawSnippet<[ModuleInstance, boolean]>((moduleWindow, inFocus) => ({
			render: () => `<button>Play ${moduleWindow().id}</button>`,
			setup: (element) =>
				toStore(inFocus).subscribe((value) => element.setAttribute('data-in-focus', String(value)))
		}));
		const play = (id: string) => screen.findByRole('button', { name: `Play ${id}`, hidden: true });
		const isToldInFocus = async (id: string) => {
			await tick();
			return (await play(id)).dataset.inFocus === 'true';
		};
		const slotOf = (id: string) =>
			document.querySelector<HTMLElement>(`[data-dialog-of="${id}"]`) ?? undefined;
		const dialogOf = (id: string) => within(slotOf(id)!).getByRole('dialog');
		const dimOf = async (id: string) =>
			(await windowTitled(`Window ${id}`)).querySelector<HTMLElement>('[data-dimmed]');
		const zIndexOf = (id: string) => Number(slotOf(id)!.style.zIndex);
		const gearOf = async (id: string) =>
			within(await windowTitled(`Window ${id}`)).getByRole('button', { name: 'Settings' });

		async function openDialogOf(id: string) {
			await press(await gearOf(id));
			await waitFor(() => expect(dialogOf(id)).toHaveTextContent('Show tips'));
		}

		/** The browser gives the size of a dialog once it is drawn. */
		async function draw(id: string, width: number, height: number) {
			const slot = slotOf(id)!;
			vi.spyOn(slot, 'offsetWidth', 'get').mockReturnValue(width);
			vi.spyOn(slot, 'offsetHeight', 'get').mockReturnValue(height);
			const observation = resizeObservations.find(({ target }) => target === slot);
			if (!observation) throw new Error('the dialog is not observed');
			observation.callback(
				[{ target: slot } as unknown as ResizeObserverEntry],
				{} as ResizeObserver
			);
			await tick();
		}

		beforeEach(() => {
			activeLayout(
				instance('a', { zIndex: 1, moduleId: 'streamline.library' }),
				instance('b', { zIndex: 2, moduleId: 'streamline.library', x: 500, y: 300 })
			);
		});

		const renderWindows = () =>
			render(WindowManager, { content, windowSettings: () => [showTips] });

		it('dims and blocks its own window only, title bar and gear included', async () => {
			renderWindows();
			const gear = await gearOf('a');
			await openDialogOf('a');

			const blocked = gear.closest('[inert]');
			expect(blocked).toContainElement(
				within(await windowTitled('Window a')).getByText('Library: Window a')
			);
			expect(blocked).toContainElement(await play('a'));
			expect(await dimOf('a')).toBeInTheDocument();
			expect((await gearOf('b')).closest('[inert]')).toBeNull();
			expect(await dimOf('b')).not.toBeInTheDocument();
		});

		it('gives its window back when it closes, with the focus on what opened it', async () => {
			renderWindows();
			await openDialogOf('a');

			await fireEvent.keyDown(window, { key: 'Escape' });

			expect(slotOf('a')).toBeUndefined();
			expect(await dimOf('a')).not.toBeInTheDocument();
			expect((await gearOf('a')).closest('[inert]')).toBeNull();
			expect(await gearOf('a')).toHaveFocus();
		});

		it('leaves the windows where they are and as big as they are', async () => {
			renderWindows();
			const places = async () =>
				(await Promise.all(['a', 'b'].map((id) => windowTitled(`Window ${id}`)))).map(
					({ style }) => [style.left, style.top, style.width, style.height]
				);
			const before = await places();

			await openDialogOf('a');

			expect(await places()).toEqual(before);
		});

		it('opens over the middle of its window, and stays there when its content grows', async () => {
			renderWindows();
			await openDialogOf('a');

			await draw('a', 200, 100);
			expect(slotOf('a')).toHaveStyle({ left: '150px', top: '100px' });

			await draw('a', 200, 140);
			expect(slotOf('a')).toHaveStyle({ left: '150px', top: '100px' });
		});

		it('follows a drag, and saves nothing', async () => {
			renderWindows();
			await openDialogOf('a');
			await draw('a', 200, 100);
			layoutUpdateInstance.mockClear();

			dragsBySlot.get(slotOf('a')!)!(30, -20);
			await tick();

			expect(slotOf('a')).toHaveStyle({ left: '180px', top: '80px' });
			expect(layoutUpdateInstance).not.toHaveBeenCalled();
		});

		it('stays inside when the app gets small, and goes back when it gets big again', async () => {
			renderWindows();
			await openDialogOf('b');
			await draw('b', 200, 100);
			expect(slotOf('b')).toHaveStyle({ left: '550px', top: '350px' });
			const workspace = slotOf('b')!.parentElement!;

			resizeViewport(workspace, 600, 400);
			await tick();
			expect(slotOf('b')).toHaveStyle({ left: '400px', top: '300px' });

			resizeViewport(workspace, 1000, 600);
			await tick();
			expect(slotOf('b')).toHaveStyle({ left: '550px', top: '350px' });
		});

		it('can be open in several windows at once, each with the settings of its own window', async () => {
			renderWindows();
			await openDialogOf('a');
			await openDialogOf('b');

			await fireEvent.click(within(dialogOf('a')).getByRole('switch', { name: 'Show tips' }));

			const saved = layoutUpdateInstance.mock.calls.filter(([, patch]) => 'settingsJson' in patch);
			expect(saved).toEqual([['a', { settingsJson: '{"showTips":true}' }]]);
			expect(within(dialogOf('a')).getByRole('switch')).toBeChecked();
			expect(within(dialogOf('b')).getByRole('switch')).not.toBeChecked();
		});

		it('comes to the front with its window when it is pressed, above every window', async () => {
			renderWindows();
			await openDialogOf('a');
			await openDialogOf('b');
			expect(zIndexOf('b')).toBeGreaterThan(zIndexOf('a'));

			await fireEvent.pointerDown(dialogOf('a'));

			expect(zIndexOf('a')).toBeGreaterThan(zIndexOf('b'));
			expect(await windowTitled('Window a')).toHaveStyle({ zIndex: '2' });
			expect(zIndexOf('b')).toBeGreaterThan(2);
		});

		it('stays in place when the dialog of another window closes', async () => {
			renderWindows();
			await openDialogOf('a');
			await openDialogOf('b');
			const dialogOfB = dialogOf('b');

			await fireEvent.click(within(dialogOf('a')).getByRole('button', { name: 'Close' }));

			expect(slotOf('a')).toBeUndefined();
			expect(dialogOf('b')).toBe(dialogOfB);
		});

		it('gets the focus and comes to the front when its dimmed window is pressed', async () => {
			renderWindows();
			await openDialogOf('a');
			await openDialogOf('b');

			const dim = (await dimOf('a'))!;
			await fireEvent.pointerDown(dim);
			const takesFocusAway = await fireEvent.mouseDown(dim);

			expect(takesFocusAway).toBe(false);
			expect(dialogOf('a')).toHaveFocus();
			expect(zIndexOf('a')).toBeGreaterThan(zIndexOf('b'));
		});

		it('goes when its window goes', async () => {
			const { unmount } = renderWindows();
			await openDialogOf('a');

			unmount();

			expect(slotOf('a')).toBeUndefined();
		});

		describe('and the window in focus', () => {
			const hasBorder = async (id: string) =>
				(await windowTitled(`Window ${id}`)).hasAttribute('data-in-focus');

			it('is the one the dialog belongs to while the user works in the dialog', async () => {
				renderWindows();
				await fireEvent.pointerDown(await play('b'));

				await openDialogOf('a');

				expect(await hasBorder('a')).toBe(true);
				expect(await hasBorder('b')).toBe(false);
			});

			it('is not told so while it has a dialog, as its keys would work behind it', async () => {
				renderWindows();
				await fireEvent.pointerDown(await play('a'));
				expect(await isToldInFocus('a')).toBe(true);

				await openDialogOf('a');
				expect(await isToldInFocus('a')).toBe(false);

				await fireEvent.keyDown(window, { key: 'Escape' });
				expect(await isToldInFocus('a')).toBe(true);
			});

			it('can be another one, which is told so and has the keys', async () => {
				renderWindows();
				await openDialogOf('a');

				await fireEvent.pointerDown(await play('b'));
				(await play('b')).focus();
				await fireEvent.keyDown(await play('b'), { key: 'Escape' });

				expect(await isToldInFocus('b')).toBe(true);
				expect(dialogOf('a')).toBeInTheDocument();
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
