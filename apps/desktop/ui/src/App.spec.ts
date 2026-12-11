import { render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App.svelte';

const { appVersion } = vi.hoisted(() => ({ appVersion: vi.fn() }));

vi.mock('./lib/bindings', () => ({ commands: { appVersion } }));

describe('App', () => {
	beforeEach(() => {
		appVersion.mockResolvedValue('1.2.3');
	});

	it('shows the app name', () => {
		render(App);

		expect(screen.getByRole('heading', { name: 'Streamline' })).toBeInTheDocument();
	});

	it('shows the version from Rust in the status bar', async () => {
		render(App);

		expect(await screen.findByText(/v1\.2\.3/)).toBeInTheDocument();
		expect(screen.getByText('0 encoders active')).toBeInTheDocument();
	});

	it('leaves the version out when Rust does not answer', async () => {
		appVersion.mockRejectedValue(new Error('no IPC'));
		const unhandledRejection = vi.fn();
		process.on('unhandledRejection', unhandledRejection);

		const { container } = render(App);
		await new Promise((resolve) => setTimeout(resolve, 0));
		process.off('unhandledRejection', unhandledRejection);

		expect(unhandledRejection).not.toHaveBeenCalled();
		expect(container.textContent).not.toMatch(/\bv\b/);
	});

	it('fills the window with the theme background', () => {
		const { container } = render(App);

		expect(container.firstElementChild).toHaveClass('h-screen', 'w-screen', 'bg-primary-950');
	});
});
