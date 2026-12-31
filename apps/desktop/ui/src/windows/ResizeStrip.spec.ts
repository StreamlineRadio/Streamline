import { fireEvent, render } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import ResizeStrip from './ResizeStrip.svelte';

/** Where the content of the window ends. The border comes after it. */
const CONTENT_RIGHT = 300;

function showBeside(content: string) {
	const { container } = render(ResizeStrip);
	container.insertAdjacentHTML('afterbegin', content);
	const strip = container.querySelector<HTMLElement>('[data-resize-edge]')!;
	strip.getBoundingClientRect = () => ({ right: CONTENT_RIGHT }) as DOMRect;
	const beside = container.firstElementChild as HTMLElement;
	const movePointer = (target: Element, fromEdge: number, buttons = 0) =>
		fireEvent.pointerMove(target, { clientX: CONTENT_RIGHT - fromEdge, buttons });
	return { strip, beside, movePointer };
}

function showBesideScroller(contentHeight: number) {
	const shown = showBeside('<ul style="overflow-y: scroll"><li></li></ul>');
	Object.defineProperties(shown.beside, {
		clientHeight: { value: 100 },
		scrollHeight: { value: contentHeight }
	});
	return shown;
}

describe('ResizeStrip', () => {
	it('takes no room until the pointer is on a scrollbar', () => {
		const { strip } = showBesideScroller(400);

		expect(strip).toHaveStyle({ width: '0px' });
	});

	it.each([1, 3])(
		'lies over the outer 3 px of a scrollbar when the pointer is %i px from the edge',
		async (fromEdge) => {
			const { strip, beside, movePointer } = showBesideScroller(400);

			await movePointer(beside, fromEdge);

			expect(strip).toHaveStyle({ width: '3px' });
		}
	);

	it('leaves the rest of the scrollbar alone', async () => {
		const { strip, beside, movePointer } = showBesideScroller(400);

		await movePointer(beside, 4);

		expect(strip).toHaveStyle({ width: '0px' });
	});

	it('is as wide as the edge of any other window while there is nothing to scroll', async () => {
		const { strip, beside, movePointer } = showBesideScroller(100);

		await movePointer(beside, 7);

		expect(strip).toHaveStyle({ width: '7px' });
	});

	it('leaves what is in a list alone, and what does not scroll', async () => {
		const { strip, beside, movePointer } = showBesideScroller(400);

		await movePointer(beside.firstElementChild!, 1);
		expect(strip).toHaveStyle({ width: '0px' });

		beside.style.overflowY = 'hidden';
		await movePointer(beside, 1);
		expect(strip).toHaveStyle({ width: '0px' });
	});

	it('stays away while a button is down, as in a drag of songs', async () => {
		const { strip, beside, movePointer } = showBesideScroller(400);

		await movePointer(beside, 1, 1);

		expect(strip).toHaveStyle({ width: '0px' });
	});

	it('stays while the pointer is on it, and goes when the pointer leaves', async () => {
		const { strip, beside, movePointer } = showBesideScroller(400);
		await movePointer(beside, 2);

		await movePointer(strip, 1);
		expect(strip).toHaveStyle({ width: '3px' });

		await fireEvent.pointerLeave(strip);
		expect(strip).toHaveStyle({ width: '0px' });
	});

	it('scrolls with the wheel what it lies over', async () => {
		const { strip, beside, movePointer } = showBesideScroller(400);
		beside.scrollBy = vi.fn();
		await movePointer(beside, 2);

		await fireEvent.wheel(strip, { deltaY: 86 });

		expect(beside.scrollBy).toHaveBeenCalledExactlyOnceWith(0, 86);
	});
});
