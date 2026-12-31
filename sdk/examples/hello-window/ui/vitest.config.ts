import { svelte } from '@sveltejs/vite-plugin-svelte';
import { svelteTesting } from '@testing-library/svelte/vite';
import { defineConfig } from 'vitest/config';

// `svelteTesting` takes the page away after each test.
export default defineConfig({
	plugins: [svelte(), svelteTesting()],
	test: { environment: 'jsdom' }
});
