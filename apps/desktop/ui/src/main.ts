import { config as iconConfig } from '@fortawesome/fontawesome-svg-core';
import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { captureAppKeys } from './lib/key-capture';
import { refuseOtherDrags } from './lib/other-drags';
import { passFileDragsToHost } from './lib/webview2-file-drag';
import { getLocale } from './paraglide/runtime.js';

const target = document.getElementById('app');
if (!target) throw new Error('#app element missing from index.html');

// The CSP blocks the <style> FontAwesome would inject. app.css imports its stylesheet instead.
iconConfig.autoAddCss = false;
document.documentElement.lang = getLocale();
captureAppKeys();
passFileDragsToHost();
refuseOtherDrags();

export default mount(App, { target });
