//! The Shoutcast client against in-process fake servers, and against the local Shoutcast test
//! server.

mod fake_server;
mod local_shoutcast;
#[path = "../ports/mod.rs"]
mod ports;
mod support;
mod titles;
