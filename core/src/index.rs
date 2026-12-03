//! Remote metadata sidecar stored in PikPak at `/<root>/.pikpak-photos/index/<device>.json`.
//! Lets a reinstalled app (or a second phone) reuse capture dates and thumbnails.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IndexFile {
    pub version: u32,
    pub device_id: String,
    pub updated_at: i64,
    pub entries: Vec<IndexEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IndexEntry {
    /// Remote path.
    pub p: String,
    /// Size in bytes; entry applies only while size matches.
    pub s: u64,
    /// Capture time, unix seconds.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub t: Option<i64>,
    /// Date source.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ds: Option<String>,
    /// Thumbnail key under `.pikpak-photos/thumbs/<key>.jpg`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub th: Option<String>,
}

pub const VERSION: u32 = 1;
