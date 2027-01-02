//! The Icecast client against an in-process fake server and against the local Icecast test server.

mod aac;
#[path = "../certificates/mod.rs"]
mod certificates;
#[path = "../deck/mod.rs"]
mod deck;
mod fake_server;
mod local_icecast;
mod metadata;
mod ogg;
mod ogg_reconnect;
mod ogg_titles;
#[path = "../ports/mod.rs"]
mod ports;
mod relay;
mod support;
mod titles;
mod tls;
