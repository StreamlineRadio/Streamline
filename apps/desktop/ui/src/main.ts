import { config as iconConfig } from '@fortawesome/fontawesome-svg-core';
import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { captureAppKeys } from './lib/key-capture';
import { passFileDragsToHost } from './lib/webview2-file-drag';
import { getLocale } from './paraglide/runtime.js';
import PopOut from './PopOut.svelte';

const target = document.getElementById('app');
if (!target) throw new Error('#app element missing from index.html');

// The CSP blocks the <style> FontAwesome would inject. app.css imports its stylesheet instead.
iconConfig.autoAddCss = false;
document.documentElement.lang = getLocale();
captureAppKeys();
passFileDragsToHost();

// A pop-out window has the module it is for in its URL (module_ui.rs).
const moduleId = new URLSearchParams(location.search).get('module');

export default moduleId ? mount(PopOut, { target, props: { moduleId } }) : mount(App, { target });
