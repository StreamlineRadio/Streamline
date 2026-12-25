import { defineConfig } from 'vite';

/** The script of the page that a module UI runs in. The host serves it as `page.js`. */
export default defineConfig({
	clearScreen: false,
	build: {
		emptyOutDir: false,
		copyPublicDir: false,
		rolldownOptions: {
			input: 'src/module-page/main.ts',
			output: { format: 'iife', entryFileNames: 'module-page.js' }
		}
	}
});
