//! Media type detection by extension and magic bytes.

use crate::naming::extension;
use crate::types::MediaKind;

const PHOTO_EXT: &[&str] = &[
    "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "avif", "bmp", "tif", "tiff", "dng", "cr2",
    "cr3", "nef", "arw", "orf", "rw2", "raf",
];
const VIDEO_EXT: &[&str] = &[
    "mp4", "mov", "m4v", "3gp", "mkv", "avi", "webm", "mts", "m2ts", "wmv", "mpg", "mpeg",
];

pub fn kind_from_name(name: &str) -> Option<MediaKind> {
    let ext = extension(name);
    if PHOTO_EXT.contains(&ext.as_str()) {
        Some(MediaKind::Photo)
    } else if VIDEO_EXT.contains(&ext.as_str()) {
        Some(MediaKind::Video)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Jpeg,
    Png,
    Heif,
    Webp,
    Tiff,
    IsoBmff, // mp4 / mov / 3gp
    Other,
}

/// Sniff the container from the first bytes. Server mime types are unreliable
/// (PikPak reports some `.jpg` files as `image/png`).
pub fn sniff(head: &[u8]) -> Container {
    if head.len() >= 3 && head[..3] == [0xFF, 0xD8, 0xFF] {
        return Container::Jpeg;
    }
    if head.len() >= 8 && head[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Container::Png;
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Container::Webp;
    }
    if head.len() >= 4 && (&head[..4] == b"II*\0" || &head[..4] == b"MM\0*") {
        return Container::Tiff;
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        if [b"heic", b"heix", b"mif1", b"msf1", b"heim", b"heis", b"avif"]
            .iter()
            .any(|b| brand == *b)
        {
            return Container::Heif;
        }
        return Container::IsoBmff;
    }
    Container::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_name() {
        assert_eq!(kind_from_name("IMG_1.JPG"), Some(MediaKind::Photo));
        assert_eq!(kind_from_name("a.MOV"), Some(MediaKind::Video));
        assert_eq!(kind_from_name("x.json"), None);
        assert_eq!(kind_from_name("noext"), None);
    }

    #[test]
    fn magic() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE1]), Container::Jpeg);
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Container::Png);
        assert_eq!(sniff(b"\0\0\0\x18ftypheic\0\0\0\0"), Container::Heif);
        assert_eq!(sniff(b"\0\0\0\x18ftypisom\0\0\0\0"), Container::IsoBmff);
        assert_eq!(sniff(b"\0\0\0\x14ftypqt  \0\0\0\0"), Container::IsoBmff);
    }
}
