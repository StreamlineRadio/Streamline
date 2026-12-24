import { openModulePage } from './module-page';

// Set by the page that the host writes (ui_protocol.rs).
const { module: moduleId, entry } = document.currentScript!.dataset;

openModulePage({
	moduleId: moduleId!,
	entry: entry!,
	host: window.parent,
	importModule: (url) => import(/* @vite-ignore */ url)
});
