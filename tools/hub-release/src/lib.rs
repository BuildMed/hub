//! `hub-release`: the steps around a release that a person runs by hand, each
//! after the owner's yes to that one build.
//!
//! [`development`] publishes a packaged build as a Development version, or
//! puts an earlier one back. [`package`] checks what the product's own
//! packaging step made. Chunking, signing and uploading are `hub-publish`'s,
//! and the key comes from 1Password through `hub-keys`.

pub mod development;
pub mod package;

use std::fmt;

/// Why nothing was published, in words the person running it can act on.
#[derive(Debug)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

macro_rules! from {
    ($($error:ty),*) => {$(
        impl From<$error> for Error {
            fn from(e: $error) -> Self {
                Self(e.to_string())
            }
        }
    )*};
}
from!(
    hub_keys::Error,
    hub_publish::PublishError,
    hub_publish::budget::BudgetError,
    hub_publish::store::StoreError,
    hub_publish::upload::UploadError
);

/// An [`Error`] from a format string.
macro_rules! refuse {
    ($($text:tt)*) => {
        $crate::Error(format!($($text)*))
    };
}
pub(crate) use refuse;
