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
    /// Motion Photo video offset from the end of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mo: Option<i64>,
    /// For a Live Photo video: remote path of the still it was explicitly paired with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pt: Option<String>,
}

pub const VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_file_without_new_fields_parses() {
        let json = r#"{"version":1,"device_id":"d","updated_at":1,"entries":[{"p":"/a.jpg","s":3,"t":5}]}"#;
        let f: IndexFile = serde_json::from_str(json).unwrap();
        assert_eq!(f.entries[0].mo, None);
        assert_eq!(f.entries[0].pt, None);
    }

    #[test]
    fn serializes_without_empty_fields() {
        let e = IndexEntry { p: "/a.jpg".into(), s: 3, t: None, ds: None, th: None, mo: None, pt: None };
        let json = serde_json::to_string(&e).unwrap();
        assert!(!json.contains("\"mo\"") && !json.contains("\"pt\""), "{json}");
        let e = IndexEntry { mo: Some(10), pt: Some("/s.heic".into()), ..e };
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"mo\":10") && json.contains("\"pt\":\"/s.heic\""), "{json}");
    }
}
