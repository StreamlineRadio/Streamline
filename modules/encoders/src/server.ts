import type { StreamServer } from './types';

export const serverOf = ({ host, port, tls }: StreamServer): StreamServer => ({ host, port, tls });

/** The rule of the host for whether a stored password goes along. The user name and the mount are no part of it. */
export const isSameServer = (one: StreamServer, other: StreamServer): boolean =>
	one.host.toLowerCase() === other.host.toLowerCase() &&
	one.port === other.port &&
	one.tls === other.tls;

export function serverText({ host, port, tls }: StreamServer): string {
	const address = host.includes(':') ? `[${host}]` : host;
	return `${tls ? 'https' : 'http'}://${address}:${port}`;
}
