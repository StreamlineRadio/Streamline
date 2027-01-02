import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';
import type { SvelteConfig } from '@sveltejs/vite-plugin-svelte';

export default {
	preprocess: vitePreprocess(),
	compilerOptions: {
		// Libraries such as @fortawesome/svelte-fontawesome still use the legacy syntax.
		runes: ({ filename }) => (filename.split(/[/\\]/).includes('node_modules') ? undefined : true)
	}
} satisfies SvelteConfig;
