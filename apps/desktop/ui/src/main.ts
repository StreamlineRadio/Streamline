import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { getLocale } from './paraglide/runtime.js';

const target = document.getElementById('app');
if (!target) throw new Error('#app element missing from index.html');

document.documentElement.lang = getLocale();

export default mount(App, { target });
