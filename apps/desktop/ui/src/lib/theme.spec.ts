import themeCss from '@streamline/components/theme.css?raw';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { onThemeChange, readTheme, THEME_VARIABLES } from './theme';

const page = document.documentElement;
const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('the theme', () => {
	afterEach(() => page.removeAttribute('style'));

	it('has every variable of theme.css, and no other', () => {
		const inCss = [...themeCss.matchAll(/^\s*(--[\w-]+):/gm)].map(([, name]) => name);

		expect(THEME_VARIABLES).toEqual(inCss);
	});

	it('is read as it is in this page now', () => {
		page.style.setProperty('--color-primary-900', ' #243741');
		page.style.setProperty('--color-info-50', '#f4f7fa');
		page.style.setProperty('--something-else', '1px');

		expect(readTheme()).toEqual({ '--color-primary-900': '#243741', '--color-info-50': '#f4f7fa' });
	});

	it('is followed from one change of its values to the next', async () => {
		page.style.setProperty('--color-primary-900', '#243741');
		const listener = vi.fn();
		const stop = onThemeChange(listener);

		page.style.setProperty('--color-primary-900', 'white');
		page.style.setProperty('--color-primary-100', 'black');
		await settled();
		expect(listener).toHaveBeenCalledExactlyOnceWith({
			'--color-primary-900': 'white',
			'--color-primary-100': 'black'
		});

		page.style.cursor = 'move';
		await settled();
		expect(listener).toHaveBeenCalledOnce();

		stop();
		page.style.setProperty('--color-primary-900', 'gray');
		await settled();
		expect(listener).toHaveBeenCalledOnce();
	});
});
