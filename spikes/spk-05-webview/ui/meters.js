// Meter banks for the SPK-05 bench. Two renderers: DOM (transform on divs) and canvas (one per meter).

const BAR_WIDTH = 200;

const toDecibels = (level) => (level <= 0 ? '-inf' : (20 * Math.log10(level)).toFixed(1));

const createDomBank = (container, count) => {
	const meters = [];
	for (let meterIndex = 0; meterIndex < count; meterIndex++) {
		const meterElement = document.createElement('div');
		meterElement.className = 'meter';
		const label = document.createElement('span');
		label.className = 'meter-label';
		label.textContent = `M${meterIndex + 1}`;
		meterElement.append(label);
		const channels = [];
		const bars = document.createElement('div');
		bars.className = 'bars';
		for (let channelIndex = 0; channelIndex < 2; channelIndex++) {
			const bar = document.createElement('div');
			bar.className = 'bar';
			const fill = document.createElement('div');
			fill.className = 'fill';
			const peak = document.createElement('div');
			peak.className = 'peak';
			bar.append(fill, peak);
			bars.append(bar);
			channels.push({ fill, peak });
		}
		const readout = document.createElement('span');
		readout.className = 'readout';
		meterElement.append(bars, readout);
		container.append(meterElement);
		meters.push({ channels, readout, lastReadout: '' });
	}
	return {
		draw(levels) {
			meters.forEach((meter, meterIndex) => {
				const base = meterIndex * 4;
				meter.channels.forEach((channel, channelIndex) => {
					const peakLevel = levels[base + channelIndex];
					const rmsLevel = levels[base + 2 + channelIndex];
					channel.fill.style.transform = `scaleX(${rmsLevel})`;
					channel.peak.style.transform = `translateX(${peakLevel * (BAR_WIDTH - 2)}px)`;
				});
				const readoutText = toDecibels(Math.max(levels[base], levels[base + 1]));
				if (readoutText !== meter.lastReadout) {
					meter.readout.textContent = readoutText;
					meter.lastReadout = readoutText;
				}
			});
		}
	};
};

const createCanvasBank = (container, count) => {
	const pixelRatio = window.devicePixelRatio || 1;
	const meters = [];
	for (let meterIndex = 0; meterIndex < count; meterIndex++) {
		const meterElement = document.createElement('div');
		meterElement.className = 'meter';
		const label = document.createElement('span');
		label.className = 'meter-label';
		label.textContent = `M${meterIndex + 1}`;
		const canvas = document.createElement('canvas');
		canvas.width = (BAR_WIDTH + 50) * pixelRatio;
		canvas.height = 20 * pixelRatio;
		canvas.style.width = `${BAR_WIDTH + 50}px`;
		canvas.style.height = '20px';
		meterElement.append(label, canvas);
		container.append(meterElement);
		const canvasCtx = canvas.getContext('2d');
		canvasCtx.scale(pixelRatio, pixelRatio);
		canvasCtx.font = '10px monospace';
		meters.push({ canvasCtx });
	}
	return {
		draw(levels) {
			meters.forEach((meter, meterIndex) => {
				const base = meterIndex * 4;
				const canvasCtx = meter.canvasCtx;
				canvasCtx.clearRect(0, 0, BAR_WIDTH + 50, 20);
				for (let channelIndex = 0; channelIndex < 2; channelIndex++) {
					const top = channelIndex * 10 + 1;
					canvasCtx.fillStyle = '#1f2937';
					canvasCtx.fillRect(0, top, BAR_WIDTH, 8);
					canvasCtx.fillStyle = '#22c55e';
					canvasCtx.fillRect(0, top, levels[base + 2 + channelIndex] * BAR_WIDTH, 8);
					canvasCtx.fillStyle = '#f59e0b';
					canvasCtx.fillRect(levels[base + channelIndex] * (BAR_WIDTH - 2), top, 2, 8);
				}
				canvasCtx.fillStyle = '#e5e7eb';
				canvasCtx.fillText(toDecibels(Math.max(levels[base], levels[base + 1])), BAR_WIDTH + 6, 14);
			});
		}
	};
};

const ROW_HEIGHT = 22;
const COLUMN_WIDTH = 320;

const createSingleCanvasBank = (container, count) => {
	const pixelRatio = window.devicePixelRatio || 1;
	const columns = Math.max(1, Math.floor(container.clientWidth / COLUMN_WIDTH));
	const rows = Math.ceil(count / columns);
	const canvas = document.createElement('canvas');
	canvas.width = columns * COLUMN_WIDTH * pixelRatio;
	canvas.height = rows * ROW_HEIGHT * pixelRatio;
	canvas.style.width = `${columns * COLUMN_WIDTH}px`;
	canvas.style.height = `${rows * ROW_HEIGHT}px`;
	container.style.display = 'block';
	container.append(canvas);
	const canvasCtx = canvas.getContext('2d');
	canvasCtx.scale(pixelRatio, pixelRatio);
	canvasCtx.font = '10px monospace';
	return {
		draw(levels) {
			canvasCtx.clearRect(0, 0, columns * COLUMN_WIDTH, rows * ROW_HEIGHT);
			for (let meterIndex = 0; meterIndex < count; meterIndex++) {
				const base = meterIndex * 4;
				const left = (meterIndex % columns) * COLUMN_WIDTH;
				const top = Math.floor(meterIndex / columns) * ROW_HEIGHT;
				canvasCtx.fillStyle = '#9ca3af';
				canvasCtx.fillText(`M${meterIndex + 1}`, left, top + 14);
				const barLeft = left + 34;
				for (let channelIndex = 0; channelIndex < 2; channelIndex++) {
					const barTop = top + 2 + channelIndex * 10;
					canvasCtx.fillStyle = '#1f2937';
					canvasCtx.fillRect(barLeft, barTop, BAR_WIDTH, 8);
					canvasCtx.fillStyle = '#22c55e';
					canvasCtx.fillRect(barLeft, barTop, levels[base + 2 + channelIndex] * BAR_WIDTH, 8);
					canvasCtx.fillStyle = '#f59e0b';
					canvasCtx.fillRect(barLeft + levels[base + channelIndex] * (BAR_WIDTH - 2), barTop, 2, 8);
				}
				canvasCtx.fillStyle = '#e5e7eb';
				canvasCtx.fillText(
					toDecibels(Math.max(levels[base], levels[base + 1])),
					barLeft + BAR_WIDTH + 6,
					top + 14
				);
			}
		}
	};
};

export const createMeterBank = (container, count, renderer) => {
	container.replaceChildren();
	container.style.display = '';
	if (renderer === 'canvas') return createCanvasBank(container, count);
	if (renderer === 'canvas-single') return createSingleCanvasBank(container, count);
	return createDomBank(container, count);
};

const decodeFrame = (message) => {
	if (message instanceof ArrayBuffer || ArrayBuffer.isView(message) || Array.isArray(message)) {
		const buffer =
			message instanceof ArrayBuffer
				? message
				: ArrayBuffer.isView(message)
					? message.buffer.slice(message.byteOffset, message.byteOffset + message.byteLength)
					: new Uint8Array(message).buffer;
		const view = new DataView(buffer);
		const count = view.getUint32(12, true);
		return {
			sentAt: view.getFloat64(0, true),
			sequence: view.getUint32(8, true),
			levels: new Float32Array(buffer, 16, count * 4),
			raw: true
		};
	}
	return { sentAt: message.t, sequence: message.s, levels: message.m, raw: false };
};

export const percentiles = (values) => {
	if (values.length === 0) return null;
	const sorted = [...values].sort((left, right) => left - right);
	const pick = (fraction) =>
		sorted[Math.min(sorted.length - 1, Math.floor(fraction * sorted.length))];
	const mean = sorted.reduce((sum, value) => sum + value, 0) / sorted.length;
	return {
		count: sorted.length,
		mean: Number(mean.toFixed(3)),
		p50: Number(pick(0.5).toFixed(3)),
		p95: Number(pick(0.95).toFixed(3)),
		p99: Number(pick(0.99).toFixed(3)),
		max: Number(sorted[sorted.length - 1].toFixed(3))
	};
};

/// Starts a 30 Hz meter stream from Rust and draws the latest frame on each animation frame.
export const runMeters = async ({ container, count, renderer, raw, hz = 30 }) => {
	const { invoke, Channel } = window.__TAURI__.core;
	const bank = createMeterBank(container, count, renderer);
	const arrivalIntervals = [];
	const deliveryLatencies = [];
	const animationFrameIntervals = [];
	const drawTimes = [];
	let previousArrival = null;
	let previousSequence = null;
	let missedFrames = 0;
	let receivedFrames = 0;
	let latestFrame = null;
	let drawnSequence = null;
	let running = true;
	let lastAnimationFrame = null;
	let firstDrawDone;
	const firstDraw = new Promise((resolve) => (firstDrawDone = resolve));

	const channel = new Channel();
	channel.onmessage = (message) => {
		const arrival = performance.timeOrigin + performance.now();
		const frame = decodeFrame(message);
		receivedFrames++;
		if (previousArrival !== null) arrivalIntervals.push(arrival - previousArrival);
		if (previousSequence !== null && frame.sequence > previousSequence + 1) {
			missedFrames += frame.sequence - previousSequence - 1;
		}
		previousArrival = arrival;
		previousSequence = frame.sequence;
		deliveryLatencies.push(arrival - frame.sentAt);
		latestFrame = frame;
	};

	const onAnimationFrame = (timestamp) => {
		if (!running) return;
		if (lastAnimationFrame !== null) animationFrameIntervals.push(timestamp - lastAnimationFrame);
		lastAnimationFrame = timestamp;
		if (latestFrame && latestFrame.sequence !== drawnSequence) {
			const drawStart = performance.now();
			bank.draw(latestFrame.levels);
			drawTimes.push(performance.now() - drawStart);
			drawnSequence = latestFrame.sequence;
			firstDrawDone();
		}
		requestAnimationFrame(onAnimationFrame);
	};
	requestAnimationFrame(onAnimationFrame);
	await invoke('start_meters', { count, hz, raw, onFrame: channel });

	return {
		firstDraw,
		async stop() {
			running = false;
			await invoke('stop_meters');
			const longFrames = animationFrameIntervals.filter((interval) => interval > 50).length;
			return {
				count,
				renderer,
				raw,
				receivedFrames,
				missedFrames,
				drawnFrames: drawTimes.length,
				arrivalIntervalMs: percentiles(arrivalIntervals),
				deliveryLatencyMs: percentiles(deliveryLatencies),
				animationFrameIntervalMs: percentiles(animationFrameIntervals),
				longAnimationFramesOver50ms: longFrames,
				drawTimeMs: percentiles(drawTimes)
			};
		}
	};
};
