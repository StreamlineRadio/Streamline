import { describe, expect, it } from 'vitest';
import { m } from './paraglide/messages.js';
import { failureText } from './words';

describe('failureText', () => {
	it('says another source is on the mount, unless the stream was live before', () => {
		expect(failureText('mountInUse')).toBe('Another source is already on this mount.');
		expect(failureText('mountInUse', true)).toBe(
			'The server still holds the old connection. Trying again.'
		);
	});

	it('words every other failure the same after an outage', () => {
		expect(failureText('network', true)).toBe(failureText('network'));
	});

	it('says for a recording what is wrong with its disk', () => {
		expect(failureText('diskFull')).toBe('The disk of the recording is full.');
		expect(m.encoders_failure_disk_full({}, { locale: 'nl' })).toBe(
			'De schijf van de opname is vol.'
		);
	});

	it('says the same in Dutch', () => {
		expect(m.encoders_failure_old_connection_held({}, { locale: 'nl' })).toBe(
			'De server houdt de oude verbinding nog vast. Er wordt opnieuw geprobeerd.'
		);
	});
});
