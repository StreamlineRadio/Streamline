import { describe, expect, it } from 'vitest';
import { m } from './paraglide/messages.js';
import { failureReason, failureText, reasonsWhileTrying } from './words';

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
		expect(
			`${m.encoders_failure_old_connection_held({}, { locale: 'nl' })} ${m.encoders_failure_trying_again({}, { locale: 'nl' })}`
		).toBe('De server houdt de oude verbinding nog vast. Er wordt opnieuw geprobeerd.');
	});
});

describe('failureReason', () => {
	it('is what the window says, without what comes of it', () => {
		expect(failureReason('certificate')).toBe("The server's certificate couldn't be verified.");
		expect(failureText('certificate')).toBe(
			"The server's certificate couldn't be verified. The encoder has stopped."
		);
		expect(failureReason('aacFailed')).toBe('The program that makes AAC has stopped.');
		expect(failureText('aacFailed')).toBe('The program that makes AAC has stopped. Trying again.');
		expect(failureReason('mountInUse', true)).toBe('The server still holds the old connection.');
		expect(failureText('mountInUse', true)).toBe(
			'The server still holds the old connection. Trying again.'
		);
	});

	it('is the whole text for a failure that says no more', () => {
		expect(failureReason('aacMissing')).toBe(failureText('aacMissing'));
		expect(failureReason('network')).toBe(failureText('network'));
	});

	it('takes the language that it is asked in', () => {
		expect(failureReason('certificate', false, 'nl')).toBe(
			'Het certificaat van de server kon niet worden geverifieerd.'
		);
	});
});

describe('reasonsWhileTrying', () => {
	it('has every reason of an encoder that keeps trying, and none that stops it', () => {
		const reasons = reasonsWhileTrying('en');

		expect(reasons).toContain("Can't reach the server.");
		expect(reasons).toContain('The server still holds the old connection.');
		expect(reasons).toContain('Another source is already on this mount.');
		expect(reasons).toContain('The program that makes AAC has stopped.');
		expect(reasons).not.toContain('The server refused the user name or password.');
	});
});
