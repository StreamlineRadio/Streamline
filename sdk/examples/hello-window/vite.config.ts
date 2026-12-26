import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	// The page of a plugin loads `index.js` and no CSS file, so the styles go in the script.
	plugins: [tailwindcss(), svelte({ emitCss: false })],
	build: {
		outDir: 'dist/ui',
		lib: { entry: 'src/index.ts', formats: ['es'], fileName: 'index' }
	}
});
