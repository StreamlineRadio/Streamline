//! The host API for modules in Rust types, made from `crates/plugin-api/wit`.

wasmtime::component::bindgen!({
    path: "../plugin-api/wit",
    world: "module",
    with: { "streamline:host/http.body": crate::http::Body },
});
