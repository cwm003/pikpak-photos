//! Motion Photo detection: locate the video embedded after the still image's data.

/// Find the first occurrence of `needle` in `hay[from..]`, returning an absolute index.
fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// Number following `key` in attribute (`key="N"`) or element (`key>N<`) form.
fn number_after(hay: &[u8], key: &[u8]) -> Option<u64> {
    let mut at = find(hay, key, 0)? + key.len();
    while at < hay.len() && matches!(hay[at], b'=' | b'"' | b'\'' | b'>' | b' ' | b'\n' | b'\r' | b'\t') {
        at += 1;
    }
    let digits: Vec<u8> = hay[at..].iter().copied().take_while(u8::is_ascii_digit).collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

/// `Item:Length` of the Container item whose semantic is `MotionPhoto`.
fn container_length(head: &[u8]) -> Option<u64> {
    const ITEM: &[u8] = b"<Container:Item";
    let mut from = 0;
    while let Some(sem) = find(head, b"MotionPhoto", from) {
        from = sem + 1;
        let start = head[..sem].windows(ITEM.len()).rposition(|w| w == ITEM).unwrap_or(0);
        let end = find(head, ITEM, sem).unwrap_or(head.len());
        let item = &head[start..end];
        if find(item, b"Item:Semantic", 0).is_some() {
            if let Some(n) = number_after(item, b"Item:Length") {
                return Some(n);
            }
        }
    }
    None
}

/// Offset of the embedded video inside a Motion Photo JPEG, from its XMP in `head`.
pub fn embedded_video_offset(head: &[u8], file_size: u64) -> Option<u64> {
    let n = container_length(head).or_else(|| number_after(head, b"GCamera:MicroVideoOffset"))?;
    if n == 0 || n >= file_size {
        return None;
    }
    Some(file_size - n)
}

/// True when `bytes` (read at a candidate offset) start an ISO-BMFF `ftyp` box.
pub fn looks_like_mp4(bytes_at_offset: &[u8]) -> bool {
    bytes_at_offset.get(4..8) == Some(b"ftyp")
}

/// File names that signal a Motion Photo even before the XMP is read.
pub fn has_motion_name_hint(name: &str) -> bool {
    let n = name.to_lowercase();
    n.ends_with(".mp.jpg") || n.ends_with(".mp.jpeg") || n.starts_with("mvimg_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{jpeg_with_exif_date, jpeg_with_motion, mp4_with_creation, XmpStyle};

    const HEAD: usize = 256 * 1024;

    fn head(file: &[u8]) -> &[u8] {
        &file[..file.len().min(HEAD)]
    }

    fn check(style: XmpStyle) {
        let mp4 = mp4_with_creation(1_600_000_000);
        let file = jpeg_with_motion(5000, &mp4, style);
        let len = file.len() as u64;
        let off = embedded_video_offset(head(&file), len).unwrap();
        assert_eq!(off, len - mp4.len() as u64);
        let off = off as usize;
        assert!(looks_like_mp4(&file[off..off + 8]));
    }

    #[test]
    fn container_xmp_gives_offset() {
        check(XmpStyle::Container);
    }

    #[test]
    fn microvideo_xmp_gives_offset() {
        check(XmpStyle::MicroVideo);
    }

    #[test]
    fn no_xmp_is_none() {
        let f = jpeg_with_exif_date("2023:05:06 07:08:09");
        assert_eq!(embedded_video_offset(&f, f.len() as u64), None);
    }

    #[test]
    fn rejects_offset_not_at_ftyp() {
        let mp4 = mp4_with_creation(1_600_000_000);
        let file = jpeg_with_motion(5000, &mp4, XmpStyle::Container);
        let len = file.len() as u64;
        // Claim the video is 10 bytes longer than it is.
        let mut bad = file.clone();
        let xmp = format!("Item:Length=\"{}\"", mp4.len());
        let at = find(&bad, xmp.as_bytes(), 0).unwrap();
        let fake = format!("Item:Length=\"{}\"", mp4.len() + 10);
        assert_eq!(xmp.len(), fake.len());
        bad[at..at + fake.len()].copy_from_slice(fake.as_bytes());
        let off = embedded_video_offset(head(&bad), len).unwrap() as usize;
        assert_eq!(off as u64, len - mp4.len() as u64 - 10);
        assert!(!looks_like_mp4(&bad[off..off + 8]));
    }

    #[test]
    fn length_past_eof_is_none() {
        let mp4 = mp4_with_creation(1_600_000_000);
        let file = jpeg_with_motion(5000, &mp4, XmpStyle::Container);
        assert_eq!(embedded_video_offset(head(&file), 100), None);
    }

    #[test]
    fn element_form_and_short_input() {
        let xmp = b"<Container:Item><Item:Semantic>MotionPhoto</Item:Semantic><Item:Length>1234</Item:Length></Container:Item>";
        assert_eq!(embedded_video_offset(xmp, 10_000), Some(10_000 - 1234));
        assert!(!looks_like_mp4(b"abc"));
        assert!(!looks_like_mp4(b""));
    }

    #[test]
    fn name_hints() {
        assert!(has_motion_name_hint("PXL_20230101_101010123.MP.jpg"));
        assert!(has_motion_name_hint("MVIMG_20190101_101010.jpg"));
        assert!(!has_motion_name_hint("IMG_1.jpg"));
    }
}
