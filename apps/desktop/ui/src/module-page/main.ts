import { openModulePage } from './module-page';

// Set by the page that the host writes (ui_protocol.rs). The page of an error has none of it.
const { module: moduleId, entry, languages } = document.currentScript!.dataset;

openModulePage({
	moduleId,
	entry,
	languages,
	host: window.parent,
	importModule: (url) => import(/* @vite-ignore */ url)
});
