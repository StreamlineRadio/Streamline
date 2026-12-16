import { config as iconConfig } from '@fortawesome/fontawesome-svg-core';
import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { getLocale } from './paraglide/runtime.js';

const target = document.getElementById('app');
if (!target) throw new Error('#app element missing from index.html');

// The CSP blocks the <style> FontAwesome would inject. app.css imports its stylesheet instead.
iconConfig.autoAddCss = false;
document.documentElement.lang = getLocale();

export default mount(App, { target });
