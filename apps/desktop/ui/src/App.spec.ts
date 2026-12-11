import { render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import App from './App.svelte';

vi.mock('./lib/bindings', () => ({
	commands: { appVersion: () => Promise.resolve('1.2.3') }
}));

describe('App', () => {
	it('shows the app name and the version from Rust', async () => {
		render(App);

		expect(screen.getByRole('heading', { name: 'Streamline' })).toBeInTheDocument();
		expect(await screen.findByText('Version 1.2.3')).toBeInTheDocument();
	});

	it('fills the window with the theme background', () => {
		const { container } = render(App);

		expect(container.firstElementChild).toHaveClass('h-screen', 'w-screen', 'bg-primary-950');
	});
});
