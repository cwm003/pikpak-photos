use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaKind {
    Photo,
    Video,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Photo => "photo",
            MediaKind::Video => "video",
        }
    }
    pub fn parse(s: &str) -> MediaKind {
        if s == "video" {
            MediaKind::Video
        } else {
            MediaKind::Photo
        }
    }
}

/// Where a capture date came from, most to least trustworthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DateSource {
    Device,
    TakeoutSidecar,
    Exif,
    VideoHeader,
    FileName,
    ModifiedTime,
}

impl DateSource {
    pub fn as_str(self) -> &'static str {
        match self {
            DateSource::Device => "device",
            DateSource::TakeoutSidecar => "takeout",
            DateSource::Exif => "exif",
            DateSource::VideoHeader => "video",
            DateSource::FileName => "filename",
            DateSource::ModifiedTime => "mtime",
        }
    }
    pub fn parse(s: &str) -> Option<DateSource> {
        Some(match s {
            "device" => DateSource::Device,
            "takeout" => DateSource::TakeoutSidecar,
            "exif" => DateSource::Exif,
            "video" => DateSource::VideoHeader,
            "filename" => DateSource::FileName,
            "mtime" => DateSource::ModifiedTime,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountConfig {
    /// e.g. https://dav.pikpak.ai
    pub server_url: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Settings {
    /// Top-level PikPak folder holding all backups. Never empty, never "/".
    pub root_name: String,
    pub wifi_only: bool,
    pub charging_only: bool,
    pub min_battery_percent: u8,
    pub schedule_enabled: bool,
    /// Daily backup time, minutes after local midnight (0..1440).
    pub schedule_time_minutes: u16,
    /// Android: also back up shortly after new photos/videos appear.
    pub backup_new_media: bool,
    pub backup_videos: bool,
    /// Play a Live/Motion Photo's video once when it opens.
    pub motion_autoplay: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            root_name: "PikPak Photos".into(),
            wifi_only: true,
            charging_only: false,
            min_battery_percent: 20,
            schedule_enabled: true,
            schedule_time_minutes: 2 * 60,
            backup_new_media: false,
            backup_videos: true,
            motion_autoplay: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BackupFolder {
    /// Platform id: Android bucket id / iOS album localIdentifier.
    pub local_folder_id: String,
    pub local_name: String,
    /// Folder name under the PikPak root.
    pub remote_name: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LocalAssetInput {
    pub local_id: String,
    pub file_name: String,
    pub size: u64,
    pub kind: MediaKind,
    /// Capture time, unix seconds UTC.
    pub taken_at: i64,
    pub modified_at: i64,
    /// Set for the second file of a two-file item, e.g. the video of an iOS Live Photo, to the
    /// `local_id` of the main asset. Companions are uploaded beside the main file, hidden from the
    /// timeline, and the main asset can only be freed once every companion is in PikPak too.
    #[uniffi(default = None)]
    pub companion_of: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceConditions {
    pub on_wifi: bool,
    pub charging: bool,
    pub battery_percent: u8,
    pub low_power_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UploadTicket {
    pub local_id: String,
    pub file_name: String,
    pub remote_path: String,
    pub size: u64,
    pub kind: MediaKind,
    /// Ready-made PUT for platforms that run the transfer themselves (iOS background URLSession).
    pub request: HttpRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UploadOutcome {
    Verified,
    AlreadyPresent,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BackupStatus {
    pub total_local: u64,
    pub pending: u64,
    pub pending_bytes: u64,
    pub uploading: u64,
    pub backed_up: u64,
    pub failed: u64,
    pub freeable_bytes: u64,
    pub freeable_count: u64,
    /// The most recent of the `failed` items, with the reason each one failed.
    pub failures: Vec<UploadFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UploadFailure {
    pub file_name: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CleanupPlan {
    pub local_ids: Vec<String>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Badge {
    BackedUp,
    NotBackedUp,
    Uploading,
    Failed,
    CloudOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TimelineItem {
    /// Stable key: "l:<local_id>" or "r:<remote_path>".
    pub key: String,
    pub local_id: Option<String>,
    pub remote_path: Option<String>,
    pub file_name: String,
    pub kind: MediaKind,
    pub size: u64,
    pub taken_at: i64,
    pub date_source: Option<DateSource>,
    pub badge: Badge,
    /// Live/Motion Photo: a paired or embedded video exists.
    pub motion: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TimelineCursor {
    pub taken_at: i64,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TimelinePage {
    pub items: Vec<TimelineItem>,
    pub next: Option<TimelineCursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScanRoot {
    pub path: String,
    pub enabled: bool,
    pub last_scan: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScanReport {
    pub folders: u64,
    pub media_files: u64,
    pub removed: u64,
    pub matched_local: u64,
}
