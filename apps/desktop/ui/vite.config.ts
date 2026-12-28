import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';
import { svelteTesting } from '@testing-library/svelte/vite';
import { defineConfig } from 'vitest/config';

export default defineConfig({
	plugins: [tailwindcss(), svelte(), svelteTesting()],
	clearScreen: false,
	// `TAURI_ENV_DEBUG` tells a debug build of the app from a release build.
	envPrefix: ['VITE_', 'TAURI_ENV_'],
	server: {
		port: 1420,
		strictPort: true
	},
	test: {
		environment: 'jsdom',
		css: { include: [/app\.css\?raw/] },
		include: ['src/**/*.spec.ts'],
		setupFiles: ['./vitest.setup.ts']
	}
});
