import { runMeters } from './meters.js';
import {
	installControl,
	installDropZone,
	installKeyLogging,
	installNativeDropLogging,
	installPointerDropTarget,
	logEvent,
	preventDropNavigation
} from './common.js';

const { invoke } = window.__TAURI__.core;

installKeyLogging();
preventDropNavigation();
installDropZone(document.querySelector('#queue-popout'));
await installPointerDropTarget();
await installNativeDropLogging();
await installControl();
logEvent({ type: 'loaded', page: 'popout' });

const meters = await runMeters({
	container: document.querySelector('#meters'),
	count: 8,
	renderer: 'dom',
	raw: false
});
await meters.firstDraw;
await invoke('popout_ready');
