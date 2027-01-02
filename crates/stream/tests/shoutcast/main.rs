//! The two Shoutcast clients, of the Shoutcast 1 protocol and of Ultravox, against in-process fake
//! servers and against the local Shoutcast test server.

#[path = "../deck/mod.rs"]
mod deck;
mod fake_server;
mod fake_ultravox;
mod local_shoutcast;
mod local_ultravox;
#[path = "../ports/mod.rs"]
mod ports;
mod support;
mod titles;
mod ultravox_server;
mod ultravox_titles;
