//! `hub-publish`: turns a build folder into the objects the hub downloads
//! (ADR 0002), in a local output folder (#10). Uploading is #16's job.
//!
//! - [`chunking`] cuts each file with FastCDC v2020 (256 KiB / 1 MiB / 4 MiB,
//!   normalisation level 1, the default gear table).
//! - [`encode`] stores each chunk as one zstd level 3 frame, or raw when
//!   compression barely helps.
//! - [`output`] writes the objects under the keys the engine reads, never
//!   overwriting a stored one.
//! - [`key`] reads the release key from its password-protected minisign file
//!   and signs the release record.
//! - [`dev`] makes a development source with throwaway keys (#18).
//! - [`publish`] ties them together, and checks every document it writes with
//!   the engine's own parsers first.
//!
//! The output is deterministic: the same build, release details and key give
//! the same bytes, signature included.

pub mod chunking;
pub mod dev;
pub mod encode;
pub mod key;
pub mod output;
pub mod publish;

pub use publish::{ContainerMode, Launch, PublishError, Release, Summary, publish};
