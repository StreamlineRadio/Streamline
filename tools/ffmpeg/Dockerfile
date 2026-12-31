# Builds the Linux and the Windows program. Debian 12 has the oldest glibc that the Linux one has to run on (2.36).
FROM debian:12-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

RUN apt-get update \
	&& apt-get install -y --no-install-recommends \
		ca-certificates curl gnupg xz-utils make gcc libc6-dev gcc-mingw-w64-x86-64-win32 \
	&& rm -rf /var/lib/apt/lists/*
