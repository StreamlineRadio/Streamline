//! The Icecast client against an in-process fake server and against the local Icecast test server.

#[path = "../certificates/mod.rs"]
mod certificates;
mod fake_server;
mod local_icecast;
mod metadata;
mod ogg;
#[path = "../ports/mod.rs"]
mod ports;
mod support;
mod tls;
