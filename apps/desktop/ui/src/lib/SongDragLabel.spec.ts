import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SongDrag, type DragPoint } from './song-drag';
import SongDragLabel from './SongDragLabel.svelte';

const WINDOW = { width: 800, height: 600 };
const LABEL = { width: 120, height: 24 };

const at = (x: number, y: number): DragPoint => ({ x, y, shift: false, copy: false });

const label = () => document.querySelector<HTMLElement>('[data-song-drag-label]');

/** Where the label is. jsdom has no layout, and leaves a last zero out of the style. */
function place() {
	const [x, y = 0] = label()!
		.style.transform.match(/-?[\d.]+/g)!
		.map(Number);
	return { x, y };
}

const drags: SongDrag[] = [];

/** Songs that are dragged to `point`. The label has its text once the drag has it. */
async function dragTo(point: DragPoint, text: string | Promise<string> = 'Yesterday') {
	const drag = new SongDrag(async () => ['a'], text);
	drags.push(drag);
	drag.move(point);
	await vi.waitFor(() => expect(label()).not.toBeNull());
	return drag;
}

describe('SongDragLabel', () => {
	beforeEach(() => {
		document.elementsFromPoint = () => [];
		vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(LABEL.width);
		vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(LABEL.height);
		window.innerWidth = WINDOW.width;
		window.innerHeight = WINDOW.height;
		render(SongDragLabel);
	});

	afterEach(() => {
		drags.splice(0).forEach((drag) => drag.cancel());
		vi.restoreAllMocks();
	});

	it('is not there while no songs are dragged', () => {
		expect(label()).toBeNull();
	});

	it('says what is dragged, below and to the right of the pointer, and follows it', async () => {
		const drag = await dragTo(at(100, 200));
		expect(label()).toHaveTextContent('Yesterday');
		expect(place()).toEqual({ x: 116, y: 216 });

		drag.move(at(300, 40));
		flushSync();

		expect(place()).toEqual({ x: 316, y: 56 });
	});

	it.each([
		['right', at(700, 200), { x: 564, y: 216 }],
		['bottom', at(100, 580), { x: 116, y: 540 }],
		['right and bottom', at(799, 599), { x: 663, y: 559 }]
	])(
		'goes to the other side of the pointer at the %s edge of the window',
		async (_edge, point, spot) => {
			await dragTo(point);

			expect(place()).toEqual(spot);
		}
	);

	it.each([
		['left and above', at(-300, -200), { x: 0, y: 0 }],
		['right and below', at(1500, 900), { x: 680, y: 576 }]
	])('stays in the window when the pointer is %s it', async (_where, point, spot) => {
		await dragTo(point);

		expect(place()).toEqual(spot);
	});

	it('shows a title as text', async () => {
		await dragTo(at(10, 10), '<b>Bold</b> & "quoted"');

		expect(label()!.textContent.trim()).toBe('<b>Bold</b> & "quoted"');
	});

	it('never catches the pointer', async () => {
		await dragTo(at(10, 10));

		expect(label()).toHaveClass('pointer-events-none', 'fixed');
	});

	it.each([
		['is dropped', (drag: SongDrag) => void drag.drop(at(10, 10))],
		['is cancelled', (drag: SongDrag) => drag.cancel()]
	])('goes when the drag %s', async (_end, finish) => {
		const drag = await dragTo(at(10, 10));

		finish(drag);
		flushSync();

		expect(label()).toBeNull();
	});
});
