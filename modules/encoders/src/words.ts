import { m } from './paraglide/messages.js';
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

/** `afterOutage`: the stream was live before this. A server that answers "mount in use" then still holds our old connection. */
export function failureText(failure: EncoderFailure, afterOutage = false): string {
	switch (failure) {
		case 'auth':
			return m.encoders_failure_auth();
		case 'forbidden':
			return m.encoders_failure_forbidden();
		case 'mountNotFound':
			return m.encoders_failure_mount_not_found();
		case 'mountInUse':
			return afterOutage
				? m.encoders_failure_old_connection_held()
				: m.encoders_failure_mount_in_use();
		case 'serverFull':
			return m.encoders_failure_server_full();
		case 'network':
			return m.encoders_failure_network();
		case 'certificate':
			return m.encoders_failure_certificate();
		case 'tls':
			return m.encoders_failure_tls();
		case 'protocol':
			return m.encoders_failure_protocol();
		case 'noPassword':
			return m.encoders_failure_no_password();
		case 'codec':
			return m.encoders_failure_codec();
		case 'aacMissing':
			return m.encoders_failure_aac_missing();
		case 'aacBlocked':
			return m.encoders_failure_aac_blocked();
		case 'aacFailed':
			return m.encoders_failure_aac_failed();
		case 'fileMissing':
			return m.encoders_failure_file_missing();
		case 'fileNotWritable':
			return m.encoders_failure_file_not_writable();
		case 'diskFull':
			return m.encoders_failure_disk_full();
		case 'fileTooLarge':
			return m.encoders_failure_file_too_large();
		case 'fileFailed':
			return m.encoders_failure_file_failed();
	}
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
