import { m } from './paraglide/messages.js';
import type { Locale } from './paraglide/runtime.js';
import type { EncoderError, EncoderFailure, EncoderRunState, FieldError } from './types';

export function stateText(state: EncoderRunState | undefined): string {
	switch (state) {
		case 'connecting':
			return m.encoders_state_connecting();
		case 'live':
			return m.encoders_state_live();
		case 'reconnecting':
			return m.encoders_state_reconnecting();
		case 'failed':
			return m.encoders_state_failed();
		case 'stopped':
			return m.encoders_state_stopped();
		case undefined:
			return m.encoders_state_off();
	}
}

/**
 * Why the encoder isn't live. The messages at the top of the app say it in these words too, so there
 * is nothing in it about what comes next.
 *
 * `afterOutage`: the stream was live before this. A server that answers "mount in use" then still
 * holds our old connection.
 */
export function failureReason(
	failure: EncoderFailure,
	afterOutage = false,
	locale?: Locale
): string {
	const options = { locale };
	switch (failure) {
		case 'auth':
			return m.encoders_failure_auth({}, options);
		case 'forbidden':
			return m.encoders_failure_forbidden({}, options);
		case 'mountNotFound':
			return m.encoders_failure_mount_not_found({}, options);
		case 'mountInUse':
			return afterOutage
				? m.encoders_failure_old_connection_held({}, options)
				: m.encoders_failure_mount_in_use({}, options);
		case 'serverFull':
			return m.encoders_failure_server_full({}, options);
		case 'network':
			return m.encoders_failure_network({}, options);
		case 'certificate':
			return m.encoders_failure_certificate({}, options);
		case 'tls':
			return m.encoders_failure_tls({}, options);
		case 'protocol':
			return m.encoders_failure_protocol({}, options);
		case 'noPassword':
			return m.encoders_failure_no_password({}, options);
		case 'codec':
			return m.encoders_failure_codec({}, options);
		case 'aacMissing':
			return m.encoders_failure_aac_missing({}, options);
		case 'aacBlocked':
			return m.encoders_failure_aac_blocked({}, options);
		case 'aacFailed':
			return m.encoders_failure_aac_failed({}, options);
		case 'fileMissing':
			return m.encoders_failure_file_missing({}, options);
		case 'fileNotWritable':
			return m.encoders_failure_file_not_writable({}, options);
		case 'diskFull':
			return m.encoders_failure_disk_full({}, options);
		case 'fileTooLarge':
			return m.encoders_failure_file_too_large({}, options);
		case 'fileFailed':
			return m.encoders_failure_file_failed({}, options);
	}
}

/** Every reason that an encoder which keeps trying can have. The other failures stop it. */
export function reasonsWhileTrying(locale?: Locale): string[] {
	const failures = [
		'forbidden',
		'mountInUse',
		'serverFull',
		'network',
		'tls',
		'protocol',
		'aacFailed'
	] as const;
	return [
		...failures.map((failure) => failureReason(failure, false, locale)),
		failureReason('mountInUse', true, locale)
	];
}

/** What the window says: the reason, and for some what comes next. */
export function failureText(failure: EncoderFailure, afterOutage = false): string {
	const reason = failureReason(failure, afterOutage);
	if (failure === 'certificate') return `${reason} ${m.encoders_failure_encoder_stopped()}`;
	if (failure === 'aacFailed' || (failure === 'mountInUse' && afterOutage)) {
		return `${reason} ${m.encoders_failure_trying_again()}`;
	}
	return reason;
}

export function startErrorText(error: EncoderError): string {
	switch (error.kind) {
		case 'invalid':
			return m.encoders_start_invalid();
		case 'noEngine':
			return m.encoders_start_no_engine();
		case 'quitting':
			return m.encoders_start_quitting();
		case 'noPassword':
			return m.encoders_failure_no_password();
		case 'tooMany':
			return m.encoders_start_too_many({ max: error.max });
		case 'failed':
			return m.encoders_start_failed();
	}
}

/** Kinds the form can't cause, like an unknown format, get the generic text. */
export function fieldErrorText(error: FieldError): string {
	switch (error.kind) {
		case 'missingName':
			return m.encoders_error_missing_name();
		case 'invalidHost':
			return m.encoders_error_invalid_host();
		case 'invalidPort':
			return m.encoders_error_invalid_port();
		case 'invalidMount':
			return m.encoders_error_invalid_mount();
		case 'unsupportedBitrate':
			return m.encoders_error_unsupported_bitrate({ kbps: String(error.value) });
		case 'unsupportedSampleRate':
			return m.encoders_error_unsupported_sample_rate();
		case 'unsupportedChannels':
			return m.encoders_error_unsupported_channels();
		case 'controlCharacter':
			return m.encoders_error_control_character();
		default:
			return m.encoders_error_unsupported();
	}
}
