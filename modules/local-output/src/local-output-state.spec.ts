import { describe, expect, it } from 'vitest';
import { readLocalOutputState, readPickFailure } from './local-output-state';

describe('readLocalOutputState', () => {
	it('is undefined until the host has published the output', () => {
		expect(readLocalOutputState(undefined)).toBeUndefined();
	});

	it('reads the device, its name, the status and the volume', () => {
		expect(
			readLocalOutputState({
				deviceId: 'pipewire:headphones',
				deviceName: 'Headphones',
				status: 'missing',
				volume: 0.5
			})
		).toEqual({
			deviceId: 'pipewire:headphones',
			deviceName: 'Headphones',
			status: 'missing',
			volume: 0.5
		});
	});

	it('reads fields that are missing or of the wrong type as no device at full volume', () => {
		expect(readLocalOutputState({ deviceId: 3, status: 'gone', volume: 'loud' })).toEqual({
			deviceId: null,
			deviceName: null,
			status: 'none',
			volume: 1
		});
	});
});

describe('readPickFailure', () => {
	it('reads the kind of the error the host gave', () => {
		for (const kind of ['noEngine', 'notFound', 'unsupported', 'failed', 'notSaved'] as const) {
			expect(readPickFailure({ kind, message: 'why' })).toBe(kind);
		}
	});

	it('reads any other error as a device that did not open', () => {
		for (const err of [{ kind: 'invalid', message: 'too long' }, 'broken', null, new Error('x')]) {
			expect(readPickFailure(err)).toBe('failed');
		}
	});
});
