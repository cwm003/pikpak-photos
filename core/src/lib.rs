//! Shared core for PikPak Photos: WebDAV backup, device/PikPak index, timeline.

uniffi::setup_scaffolding!();

pub mod cache;
pub mod dates;
pub mod dav;
pub mod db;
pub mod engine;
pub mod error;
pub mod index;
pub mod media;
pub mod motion;
pub mod naming;
pub mod pairing;
#[doc(hidden)]
pub mod testutil;
pub mod types;

pub use engine::{Engine, PlatformBridge};
pub use error::CoreError;
pub use types::*;

/// Uploads a backup runs at once. Fixed: more than this gets rate-limited by PikPak.
#[uniffi::export]
pub fn upload_concurrency() -> u32 {
    4
}
