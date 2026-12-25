import type { StreamServer } from './types';

export const serverOf = ({ host, port, tls }: StreamServer): StreamServer => ({ host, port, tls });

/** The rule of the host for whether a stored password goes along. The user name and the mount are no part of it. */
export const isSameServer = (one: StreamServer, other: StreamServer): boolean =>
	one.host.toLowerCase() === other.host.toLowerCase() &&
	one.port === other.port &&
	one.tls === other.tls;

/**
 * The rule of the host for whether a password that is stored for `savedFor` goes to `server`: the same
 * server, or the same host and port with TLS turned on. A password the user enters at a start goes
 * to the same server only.
 */
export const takesPasswordOf = (server: StreamServer, savedFor: StreamServer): boolean =>
	server.host.toLowerCase() === savedFor.host.toLowerCase() &&
	server.port === savedFor.port &&
	(server.tls || !savedFor.tls);

export function serverText({ host, port, tls }: StreamServer): string {
	const address = host.includes(':') ? `[${host}]` : host;
	return `${tls ? 'https' : 'http'}://${address}:${port}`;
}
