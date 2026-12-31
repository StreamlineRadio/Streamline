import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	// The page of a plugin loads `index.js` and no CSS file, so the styles go in the script.
	plugins: [tailwindcss(), svelte({ emitCss: false })],
	build: {
		lib: { entry: 'src/index.ts', formats: ['es'], fileName: 'index' },
		// Without this the script has the path of each file in it, up to the folders of your computer.
		rolldownOptions: { experimental: { attachDebugInfo: 'none' } }
	}
});
