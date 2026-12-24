import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { refuseDrops } from './refuse-drops';

/** What becomes of a drag of `types` over `target`. */
function drag(target: EventTarget, type: string, types = ['text/uri-list']) {
	const event = new MouseEvent(type, { bubbles: true, cancelable: true });
	const dataTransfer = { types, dropEffect: 'copy' };
	target.dispatchEvent(Object.assign(event, { dataTransfer }));
	return { isTaken: event.defaultPrevented, dropEffect: dataTransfer.dropEffect };
}

const added = (markup: string): Element => {
	document.body.insertAdjacentHTML('beforeend', markup);
	return document.body.lastElementChild!;
};

describe('refuseDrops', () => {
	let stop: () => void;

	beforeEach(() => (stop = refuseDrops()));

	afterEach(() => {
		stop();
		document.body.innerHTML = '';
	});

	it.each(['dragenter', 'dragover', 'drop'])('refuses a link that nobody takes at %s', (type) => {
		expect(drag(document.body, type)).toEqual({ isTaken: true, dropEffect: 'none' });
	});

	it('leaves a drag alone that the page takes', () => {
		const list = added('<ul></ul>');
		list.addEventListener('dragover', (event) => event.preventDefault());

		expect(drag(list, 'dragover')).toEqual({ isTaken: true, dropEffect: 'copy' });
	});

	/** On Linux the answer of the page also counts for the files that the host takes. */
	it('leaves files to the host', () => {
		expect(drag(document.body, 'dragover', ['text/uri-list', 'Files'])).toEqual({
			isTaken: false,
			dropEffect: 'copy'
		});
	});

	it.each(['<input>', '<textarea></textarea>', '<p contenteditable></p>'])(
		'lets the user drop text in %s',
		(markup) => {
			expect(drag(added(markup), 'dragover').isTaken).toBe(false);
		}
	);

	it('stops when it is told to', () => {
		stop();

		expect(drag(document.body, 'dragover').isTaken).toBe(false);
	});
});
