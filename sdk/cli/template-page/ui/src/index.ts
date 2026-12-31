import type { Mount } from '@streamline/components';
import { mount as mountApp } from 'svelte';
import App from './App.svelte';
import styles from './style.css?inline';

export const mount: Mount = (element, hostApi) => {
	document.head.append(Object.assign(document.createElement('style'), { textContent: styles }));
	mountApp(App, { target: element, props: { hostApi } });
};
