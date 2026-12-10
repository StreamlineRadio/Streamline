import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';
import { svelteTesting } from '@testing-library/svelte/vite';
import { defineConfig } from 'vitest/config';

export default defineConfig(({ mode }) => ({
	plugins: [tailwindcss(), svelte(), svelteTesting()],
	clearScreen: false,
	server: {
		port: 1420,
		// tauri dev waits on 1420. Browser mode moves up to a free port, so several checkouts can run it.
		strictPort: mode !== 'browser'
	},
	test: {
		environment: 'jsdom',
		include: ['src/**/*.spec.ts'],
		setupFiles: ['./vitest.setup.ts']
	}
}));
