//! BuildMed Hub's download Worker (ADR 0003). It verifies a signed licence pass locally or checks
//! a tester key in Workers KV, then streams one R2 object through the binding. Integrity comes from
//! the signed release metadata and chunk hashes (ADR 0002), never from this Worker.
//!
//! `access` and `http` are plain Rust; `handler` is the request flow over a `Backend` trait, tested natively
//! with a fake; `runtime` (wasm32 only) wires it to the Workers runtime.

pub mod access;
pub mod handler;
pub mod http;
pub mod index;
pub mod pass;
#[cfg(target_arch = "wasm32")]
mod runtime;
