/** Says that it runs, wherever the hostile module got it to: in a worker, or in another frame. */
if (globalThis.parent) globalThis.parent.postMessage('runs', '*');
else globalThis.postMessage('runs');
