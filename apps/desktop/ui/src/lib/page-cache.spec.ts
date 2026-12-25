import { describe, expect, it, vi } from 'vitest';
import { reloadWhenBroughtBack } from './page-cache';

const show = (persisted: boolean) =>
	window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted }));

describe('reloadWhenBroughtBack', () => {
	it('loads the page again when the webview brings it back as it was', () => {
		const reload = vi.fn();
		const stop = reloadWhenBroughtBack(reload);

		show(false);
		expect(reload).not.toHaveBeenCalled();
		show(true);
		expect(reload).toHaveBeenCalledOnce();

		stop();
		show(true);
		expect(reload).toHaveBeenCalledOnce();
	});
});
