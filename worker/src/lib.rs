//! BuildMed Hub's download Worker (ADR 0003). It authorises downloads and nothing more: it checks the tester key
//! against Workers KV, then streams exactly one R2 object per request through the binding. Integrity comes from
//! the signed release metadata and chunk hashes (ADR 0002), never from this Worker.
//!
//! `access` and `http` are plain Rust; `handler` is the request flow over a `Backend` trait, tested natively
//! with a fake; `runtime` (wasm32 only) wires it to the Workers runtime.

pub mod access;
pub mod handler;
pub mod http;
#[cfg(target_arch = "wasm32")]
mod runtime;
