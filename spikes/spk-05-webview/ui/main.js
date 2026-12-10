import { percentiles, runMeters } from './meters.js';
import {
	installControl,
	installDragSources,
	installDropZone,
	installKeyLogging,
	installNativeDropLogging,
	installPointerDropTarget,
	logEvent,
	preventDropNavigation
} from './common.js';

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const sleep = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds));
const meterContainer = document.querySelector('#meters');
const statusElement = document.querySelector('#status');

const measureIdleAnimationFrames = (milliseconds) =>
	new Promise((resolve) => {
		const intervals = [];
		let previous = null;
		const started = performance.now();
		const onAnimationFrame = (timestamp) => {
			if (previous !== null) intervals.push(timestamp - previous);
			previous = timestamp;
			if (performance.now() - started < milliseconds) requestAnimationFrame(onAnimationFrame);
			else resolve(percentiles(intervals));
		};
		requestAnimationFrame(onAnimationFrame);
	});

// Only whether WebGL runs on a software rasterizer: the renderer string names the GPU model.
const detectSoftwareWebGl = () => {
	const gl = document.createElement('canvas').getContext('webgl');
	if (!gl) return 'no webgl';
	const debugInfo = gl.getExtension('WEBGL_debug_renderer_info');
	const renderer = debugInfo ? gl.getParameter(debugInfo.UNMASKED_RENDERER_WEBGL) : '';
	return /llvmpipe|softpipe|swiftshader|software/i.test(renderer) ? 'software' : 'hardware';
};

const listenForPopout = async (label) => {
	let markReady;
	const ready = new Promise((resolve) => (markReady = resolve));
	const unlisten = await listen('popout-ready', ({ payload }) => {
		if (payload === label) markReady();
	});
	return { ready, unlisten };
};

const RENDERERS = ['dom', 'canvas', 'canvas-single'];
const METER_RUNS = [
	...[8, 32, 64].flatMap((count) => RENDERERS.map((renderer) => [count, renderer, false])),
	...RENDERERS.map((renderer) => [64, renderer, true])
];

const POPOUT_COUNT = 4;

const runBench = async (config) => {
	const phaseMilliseconds = config.phaseSeconds * 1000;
	statusElement.textContent = `bench: ${config.label}`;
	const environment = {
		userAgent: navigator.userAgent,
		devicePixelRatio: window.devicePixelRatio,
		webGl: detectSoftwareWebGl(),
		idleAnimationFrameMs: await measureIdleAnimationFrames(2000),
		popoutOpenToFirstDrawMs: []
	};
	await sleep(2000);
	await invoke('mem_snapshot', { tag: '1 window, idle' });
	await invoke('phase_begin');
	await sleep(phaseMilliseconds);
	await invoke('phase_end', { name: 'idle, 1 window', js: {} });

	for (const [count, renderer, raw] of METER_RUNS) {
		statusElement.textContent = `${count} meters ${renderer} ${raw ? 'raw' : 'json'}`;
		const meters = await runMeters({ container: meterContainer, count, renderer, raw });
		await meters.firstDraw;
		await invoke('phase_begin');
		await sleep(phaseMilliseconds);
		const js = await meters.stop();
		await invoke('phase_end', {
			name: `${count} meters, ${renderer}, ${raw ? 'raw' : 'json'}`,
			js
		});
		await sleep(500);
	}

	statusElement.textContent = 'main thread blocked';
	const blockedMeters = await runMeters({
		container: meterContainer,
		count: 32,
		renderer: 'dom',
		raw: false
	});
	await blockedMeters.firstDraw;
	await invoke('phase_begin');
	for (let elapsed = 0; elapsed < phaseMilliseconds; elapsed += 2000) {
		await sleep(1750);
		await invoke('block_main_thread', { milliseconds: 250 });
	}
	await invoke('phase_end', {
		name: '32 meters, dom, json, sync command blocks the main thread 250 ms every 2 s',
		js: await blockedMeters.stop()
	});

	meterContainer.replaceChildren();
	await sleep(3000);
	await invoke('mem_snapshot', { tag: '1 window, after meter runs' });
	for (let index = 1; index <= POPOUT_COUNT; index++) {
		statusElement.textContent = `pop-out ${index}`;
		const { ready, unlisten } = await listenForPopout(`module-${index}`);
		const openStarted = performance.now();
		await invoke('open_popout', { index });
		await ready;
		environment.popoutOpenToFirstDrawMs.push(Math.round(performance.now() - openStarted));
		unlisten();
		await sleep(4000);
		await invoke('mem_snapshot', { tag: `${index + 1} windows` });
	}

	const mainMeters = await runMeters({
		container: meterContainer,
		count: 32,
		renderer: 'dom',
		raw: false
	});
	await mainMeters.firstDraw;
	await invoke('phase_begin');
	await sleep(phaseMilliseconds);
	const js = await mainMeters.stop();
	await invoke('phase_end', {
		name: `${POPOUT_COUNT + 1} windows: main 32 meters + ${POPOUT_COUNT} pop-outs x 8 meters, dom, json`,
		js
	});

	for (let index = 1; index <= POPOUT_COUNT; index++) {
		await invoke('close_popout', { label: `module-${index}` });
	}
	await sleep(4000);
	await invoke('mem_snapshot', { tag: '1 window, after closing pop-outs' });
	await invoke('bench_finish', { env: environment });
};

const runInteractive = async (config) => {
	installKeyLogging();
	preventDropNavigation();
	installDragSources(document.querySelectorAll('.song'), config.dragMode);
	installDropZone(document.querySelector('#queue-main'));
	await installPointerDropTarget();
	await installNativeDropLogging();
	document.querySelector('#play-button').addEventListener('click', () => {
		logEvent({ type: 'click', target: 'button#play-button' });
	});
	await installControl({
		popout: async ({ index }) => {
			await invoke('open_popout', { index });
		}
	});
	await runMeters({ container: meterContainer, count: 16, renderer: 'dom', raw: false });
	statusElement.textContent = 'interactive';
	logEvent({ type: 'loaded', page: 'main' });
};

const config = await invoke('bench_config');
if (config.bench) await runBench(config);
else await runInteractive(config);
