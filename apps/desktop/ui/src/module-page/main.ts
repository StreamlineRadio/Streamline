import { openModulePage } from './module-page';

// Set by the page that the host writes (ui_protocol.rs). The page of an error has neither.
const { module: moduleId, entry } = document.currentScript!.dataset;

openModulePage({
	moduleId,
	entry,
	host: window.parent,
	importModule: (url) => import(/* @vite-ignore */ url)
});
