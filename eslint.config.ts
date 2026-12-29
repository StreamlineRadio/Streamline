import js from '@eslint/js';
import prettier from 'eslint-config-prettier';
import svelte from 'eslint-plugin-svelte';
import { defineConfig } from 'eslint/config';
import globals from 'globals';
import ts from 'typescript-eslint';
import { noHardcodedText } from './scripts/eslint/no-hardcoded-text.ts';

export default defineConfig([
	{
		ignores: [
			'**/dist/',
			'**/coverage/',
			'target/',
			'**/paraglide/',
			'apps/desktop/ui/src/lib/bindings.ts',
			'sdk/js/components/src/interfaces.ts'
		]
	},
	{
		extends: [
			js.configs.recommended,
			ts.configs.recommended,
			svelte.configs.recommended,
			prettier,
			svelte.configs.prettier
		],
		languageOptions: { globals: { ...globals.browser, ...globals.node } },
		rules: {
			'no-undef': 'off'
		}
	},
	{
		files: [
			'apps/desktop/ui/src/**/*.svelte',
			'sdk/js/components/src/**/*.svelte',
			'modules/*/src/**/*.svelte'
		],
		plugins: { streamline: { rules: { 'no-hardcoded-text': noHardcodedText } } },
		rules: { 'streamline/no-hardcoded-text': 'error' }
	},
	{
		files: ['**/*.svelte', '**/*.svelte.ts'],
		languageOptions: {
			parserOptions: {
				projectService: true,
				extraFileExtensions: ['.svelte'],
				parser: ts.parser
			}
		}
	}
]);
