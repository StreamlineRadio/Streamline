import { faPlay } from '@fortawesome/free-solid-svg-icons';
import { render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import { IconButton } from './index';

describe('icon styles', () => {
	it('are not injected at runtime, which the release CSP (style-src self) refuses', () => {
		render(IconButton, { icon: faPlay, title: 'Play' });

		expect(document.querySelector('style')).toBeNull();
	});
});
