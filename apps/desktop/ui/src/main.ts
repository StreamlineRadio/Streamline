import { config as iconConfig } from '@fortawesome/fontawesome-svg-core';
import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { captureAppKeys } from './lib/key-capture';
import { refuseOtherDrags } from './lib/other-drags';
import { reloadWhenBroughtBack } from './lib/page-cache';
import { undoInTextFields } from './lib/text-undo';
import { passFileDragsToHost } from './lib/webview2-file-drag';
import { modulePageStates } from './modules/module-pages';
import { getLocale } from './paraglide/runtime.js';
import PopOut from './PopOut.svelte';

declare global {
	interface Window {
		/** What a pop-out window is for. The host sets it before the page (module_ui.rs). */
		popOut?: { windowId: string; moduleId: string };
		/** For the host, which asks every second (page_watch.rs). */
		modulePageStates: typeof modulePageStates;
	}
}

const target = document.getElementById('app');
if (!target) throw new Error('#app element missing from index.html');

// The CSP blocks the <style> FontAwesome would inject. app.css imports its stylesheet instead.
iconConfig.autoAddCss = false;
document.documentElement.lang = getLocale();
// For app.css. WebKitGTK is the web view on Linux only.
document.documentElement.toggleAttribute('data-linux', /linux/i.test(navigator.userAgent));
captureAppKeys();
undoInTextFields();
passFileDragsToHost();
refuseOtherDrags();
reloadWhenBroughtBack();
window.modulePageStates = modulePageStates;

const { popOut } = window;

export default popOut ? mount(PopOut, { target, props: popOut }) : mount(App, { target });
