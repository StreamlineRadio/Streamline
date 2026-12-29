/** The web UI of a module that says what it and its logic know of the language, for `module-language.e2e.ts`. */

import type { HostApi } from '@streamline/components/host-api';

export async function mount(element: HTMLElement, hostApi: HostApi): Promise<void> {
	const ask = (what: string, text: string) =>
		hostApi.rpc(hostApi.instanceId, 'test:background@1', 'act', { what, text });
	const page = [
		hostApi.language,
		hostApi.text('added', { count: 3, folder: 'Intro' }),
		hostApi.text('onlyInEnglish'),
		hostApi.text('nowhere')
	];
	const logic = [
		await ask('language', ''),
		await ask('text', 'added count=3 folder=Intro'),
		await ask('text', 'onlyInEnglish'),
		await ask('text', 'nowhere')
	];
	element.textContent = [...page, ...logic].join('\n');
	// The components of the SDK go by this when the module has no message files.
	const browser = [...navigator.languages];
	setInterval(() => parent.postMessage({ shown: { page, logic, browser } }, '*'), 50);
}
