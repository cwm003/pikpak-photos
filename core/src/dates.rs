//! Capture-date resolution for remote files: Takeout sidecars, file names, EXIF, MP4 headers.
//! All results are unix seconds UTC. Naive local times are converted with `tz_offset_secs`.

use chrono::{NaiveDate, NaiveDateTime};
use once_cell::sync::Lazy;
use regex::Regex;
use std::future::Future;

use crate::error::Result;

const MIN_TS: i64 = 946_684_800; // 2000-01-01
const MAX_TS: i64 = 4_102_444_800; // 2100-01-01

fn plausible(ts: i64) -> Option<i64> {
    (MIN_TS..MAX_TS).contains(&ts).then_some(ts)
}

fn naive_to_utc(dt: NaiveDateTime, tz_offset_secs: i32) -> i64 {
    dt.and_utc().timestamp() - tz_offset_secs as i64
}

/// Thai Buddhist Era years run 543 ahead of the Common Era (2567 BE = 2024 CE).
const BE_OFFSET: i32 = 543;

fn ymdhms(y: &str, mo: &str, d: &str, h: &str, mi: &str, s: &str) -> Option<NaiveDateTime> {
    let mut year: i32 = y.parse().ok()?;
    if year >= 2500 {
        year -= BE_OFFSET;
    }
    NaiveDate::from_ymd_opt(year, mo.parse().ok()?, d.parse().ok()?)?.and_hms_opt(
        h.parse().ok()?,
        mi.parse().ok()?,
        s.parse().ok()?,
    )
}

static RE_COMPACT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?:^|[^0-9])((?:19|20|25)\d{2})(\d{2})(\d{2})[_\-T ]?(\d{2})(\d{2})(\d{2})").unwrap()
});
static RE_DASHED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"((?:19|20|25)\d{2})-(\d{2})-(\d{2})(?:[ _\-T]|\s+at\s+)(\d{2})[.\-:](\d{2})[.\-:](\d{2})",
    )
    .unwrap()
});
static RE_EPOCH_MS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:^|[^0-9])(1[0-9]{12})(?:[^0-9]|$)").unwrap());
static RE_DATE_ONLY: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:^|[^0-9])((?:19|20|25)\d{2})-?(\d{2})-?(\d{2})(?:[^0-9]|$)").unwrap());

/// Date encoded in a camera/app file name.
pub fn from_file_name(name: &str, tz_offset_secs: i32) -> Option<i64> {
    if let Some(c) = RE_COMPACT.captures(name) {
        if let Some(dt) = ymdhms(&c[1], &c[2], &c[3], &c[4], &c[5], &c[6]) {
            return plausible(naive_to_utc(dt, tz_offset_secs));
        }
    }
    if let Some(c) = RE_DASHED.captures(name) {
        if let Some(dt) = ymdhms(&c[1], &c[2], &c[3], &c[4], &c[5], &c[6]) {
            return plausible(naive_to_utc(dt, tz_offset_secs));
        }
    }
    if let Some(c) = RE_EPOCH_MS.captures(name) {
        let ms: i64 = c[1].parse().ok()?;
        if let Some(ts) = plausible(ms / 1000) {
            return Some(ts);
        }
    }
    if let Some(c) = RE_DATE_ONLY.captures(name) {
        if let Some(dt) = ymdhms(&c[1], &c[2], &c[3], "12", "00", "00") {
            return plausible(naive_to_utc(dt, tz_offset_secs));
        }
    }
    None
}

/// EXIF DateTimeOriginal (or DateTime) from the head of a JPEG/HEIF/PNG/TIFF file.
pub fn from_exif(head: &[u8], tz_offset_secs: i32) -> Option<i64> {
    let mut cur = std::io::Cursor::new(head);
    let ex = exif::Reader::new().read_from_container(&mut cur).ok()?;
    let ascii = |tag| -> Option<String> {
        let f = ex.get_field(tag, exif::In::PRIMARY)?;
        match &f.value {
            exif::Value::Ascii(v) if !v.is_empty() => {
                Some(String::from_utf8_lossy(&v[0]).trim().to_string())
            }
            _ => None,
        }
    };
    let raw = ascii(exif::Tag::DateTimeOriginal)
        .or_else(|| ascii(exif::Tag::DateTimeDigitized))
        .or_else(|| ascii(exif::Tag::DateTime))?;
    let dt = NaiveDateTime::parse_from_str(&raw, "%Y:%m:%d %H:%M:%S").ok()?;
    let offset = ascii(exif::Tag::OffsetTimeOriginal)
        .and_then(|o| parse_offset(&o))
        .unwrap_or(tz_offset_secs);
    plausible(naive_to_utc(dt, offset))
}

fn parse_offset(s: &str) -> Option<i32> {
    // "+07:00"
    let sign = match s.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let (h, m) = s[1..].split_once(':')?;
    Some(sign * (h.parse::<i32>().ok()? * 3600 + m.parse::<i32>().ok()? * 60))
}

/// Google Takeout sidecar JSON -> photoTakenTime.
pub fn from_takeout_json(json: &[u8]) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let t = v.get("photoTakenTime")?.get("timestamp")?;
    let ts = match t {
        serde_json::Value::String(s) => s.parse().ok()?,
        serde_json::Value::Number(n) => n.as_i64()?,
        _ => return None,
    };
    plausible(ts)
}

/// Map a Takeout sidecar file name to the media file name it describes.
/// `IMG_1.jpg.json` -> `IMG_1.jpg`; `IMG_1.jpg.supplemental-metadata.json` -> `IMG_1.jpg`;
/// truncated `IMG_1.jpg.supplemental-met.json` -> `IMG_1.jpg`; `IMG_1.jpg(1).json` -> `IMG_1(1).jpg`.
pub fn takeout_media_name(json_name: &str) -> Option<String> {
    let base = json_name.strip_suffix(".json").or_else(|| json_name.strip_suffix(".JSON"))?;
    let mut base = base.to_string();
    // "(n)" duplicate counter placed after the extension.
    let mut dup = None;
    if let Some(open) = base.rfind('(') {
        if base.ends_with(')') && base[open + 1..base.len() - 1].chars().all(|c| c.is_ascii_digit()) {
            dup = Some(base[open..].to_string());
            base.truncate(open);
        }
    }
    const SUPP: &str = ".supplemental-metadata";
    if let Some(dot) = base.rfind('.') {
        let tail = &base[dot..];
        if tail.len() >= 2 && SUPP.starts_with(tail) && crate::media::kind_from_name(&base).is_none() {
            base.truncate(dot);
        }
    }
    crate::media::kind_from_name(&base)?;
    Some(match dup {
        Some(d) => match base.rfind('.') {
            Some(i) => format!("{}{}{}", &base[..i], d, &base[i..]),
            None => format!("{base}{d}"),
        },
        None => base,
    })
}

const MAC_EPOCH_OFFSET: i64 = 2_082_844_800; // 1904-01-01 -> 1970-01-01

/// Movie header fields read from `moov/mvhd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mvhd {
    /// Creation time, unix seconds (None when absent or implausible).
    pub created: Option<i64>,
    /// Duration in milliseconds (None when the timescale is 0 or the header is short).
    pub duration_ms: Option<u64>,
}

/// Walk top-level ISO-BMFF boxes with ranged reads, find `moov/mvhd`, return its fields.
/// `read(offset, len)` returns up to `len` bytes starting at `offset`.
pub async fn mp4_header<F, Fut>(file_size: u64, mut read: F) -> Result<Option<Mvhd>>
where
    F: FnMut(u64, u64) -> Fut,
    Fut: Future<Output = Result<Vec<u8>>>,
{
    let mut off = 0u64;
    for _ in 0..64 {
        if off + 8 > file_size {
            break;
        }
        let hdr = read(off, 16).await?;
        if hdr.len() < 8 {
            break;
        }
        let mut size = u32::from_be_bytes(hdr[0..4].try_into().unwrap()) as u64;
        let kind = &hdr[4..8];
        let mut header_len = 8;
        if size == 1 {
            if hdr.len() < 16 {
                break;
            }
            size = u64::from_be_bytes(hdr[8..16].try_into().unwrap());
            header_len = 16;
        } else if size == 0 {
            size = file_size - off;
        }
        if size < header_len {
            break;
        }
        if kind == b"moov" {
            let want = (size - header_len).min(64 * 1024);
            let body = read(off + header_len, want).await?;
            return Ok(mvhd_in(&body));
        }
        off += size;
    }
    Ok(None)
}

/// Creation time of an mp4/mov (see [`mp4_header`]).
pub async fn from_mp4<F, Fut>(file_size: u64, read: F) -> Result<Option<i64>>
where
    F: FnMut(u64, u64) -> Fut,
    Fut: Future<Output = Result<Vec<u8>>>,
{
    Ok(mp4_header(file_size, read).await?.and_then(|m| m.created))
}

fn mvhd_in(moov: &[u8]) -> Option<Mvhd> {
    let mut i = 0usize;
    while i + 8 <= moov.len() {
        let size = u32::from_be_bytes(moov[i..i + 4].try_into().ok()?) as usize;
        if &moov[i + 4..i + 8] == b"mvhd" {
            let p = &moov[i + 8..];
            let version = *p.first()?;
            let (created, timescale, duration) = if version == 1 {
                (
                    u64::from_be_bytes(p.get(4..12)?.try_into().ok()?),
                    u32::from_be_bytes(p.get(20..24)?.try_into().ok()?) as u64,
                    p.get(24..32).map(|b| u64::from_be_bytes(b.try_into().unwrap())),
                )
            } else {
                (
                    u32::from_be_bytes(p.get(4..8)?.try_into().ok()?) as u64,
                    u32::from_be_bytes(p.get(12..16)?.try_into().ok()?) as u64,
                    p.get(16..20).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as u64),
                )
            };
            let created = if created == 0 { None } else { plausible(created as i64 - MAC_EPOCH_OFFSET) };
            let duration_ms = match duration {
                Some(d) if timescale > 0 => Some(d.saturating_mul(1000) / timescale),
                _ => None,
            };
            return Some(Mvhd { created, duration_ms });
        }
        if size < 8 {
            return None;
        }
        i += size;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        chrono::Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap().timestamp()
    }

    #[test]
    fn file_names() {
        assert_eq!(from_file_name("IMG_20251024_212955_908.jpg", 0), Some(utc(2025, 10, 24, 21, 29, 55)));
        assert_eq!(from_file_name("VID_20251024_212945_244.mp4", 0), Some(utc(2025, 10, 24, 21, 29, 45)));
        assert_eq!(from_file_name("20260205_145008.MP4", 0), Some(utc(2026, 2, 5, 14, 50, 8)));
        assert_eq!(from_file_name("PXL_20231231_235959123.jpg", 0), Some(utc(2023, 12, 31, 23, 59, 59)));
        assert_eq!(
            from_file_name("Screenshot_2024-01-02-03-04-05-123_com.app.jpg", 0),
            Some(utc(2024, 1, 2, 3, 4, 5))
        );
        assert_eq!(
            from_file_name("WhatsApp Image 2024-01-02 at 03.04.05.jpeg", 0),
            Some(utc(2024, 1, 2, 3, 4, 5))
        );
        assert_eq!(from_file_name("MaeManee_1770353654648.jpg", 0), Some(1_770_353_654));
        assert_eq!(from_file_name("GH010014_1651153831320.MP4", 0), Some(1_651_153_831));
        assert_eq!(from_file_name("IMG-20240101-WA0001.jpg", 0), Some(utc(2024, 1, 1, 12, 0, 0)));
        // Camera clip names without a year must not produce garbage.
        assert_eq!(from_file_name("A001_10061803_C235.mp4", 0), None);
        assert_eq!(from_file_name("IMG_1234.HEIC", 0), None);
        // Thai Buddhist Era years (CE + 543), as Thai-locale phones and apps name files.
        assert_eq!(from_file_name("25671231_142918_809.jpg", 0), Some(utc(2024, 12, 31, 14, 29, 18)));
        assert_eq!(from_file_name("IMG-25680115-WA0001.jpg", 0), Some(utc(2025, 1, 15, 12, 0, 0)));
    }

    #[test]
    fn tz_offset_applied() {
        // 21:29:55 at UTC+7 is 14:29:55 UTC.
        assert_eq!(
            from_file_name("IMG_20251024_212955.jpg", 7 * 3600),
            Some(utc(2025, 10, 24, 14, 29, 55))
        );
    }

    #[test]
    fn takeout() {
        let j = br#"{"title":"a.jpg","photoTakenTime":{"timestamp":"1650000000","formatted":"x"}}"#;
        assert_eq!(from_takeout_json(j), Some(1_650_000_000));
        assert_eq!(from_takeout_json(b"{}"), None);
        assert_eq!(takeout_media_name("IMG_1.jpg.json").as_deref(), Some("IMG_1.jpg"));
        assert_eq!(
            takeout_media_name("IMG_1.jpg.supplemental-metadata.json").as_deref(),
            Some("IMG_1.jpg")
        );
        assert_eq!(takeout_media_name("IMG_1.jpg.supplemental-met.json").as_deref(), Some("IMG_1.jpg"));
        assert_eq!(takeout_media_name("IMG_1.jpg(1).json").as_deref(), Some("IMG_1(1).jpg"));
        assert_eq!(takeout_media_name("metadata.json"), None);
    }

    fn mp4_with_mvhd(created_mac: u32, moov_at_end: bool) -> Vec<u8> {
        let mut ftyp = vec![0, 0, 0, 16];
        ftyp.extend_from_slice(b"ftypisom\0\0\0\0");
        let mut mvhd = vec![];
        let mvhd_body_len = 4 + 4 + 4 + 4 + 4;
        mvhd.extend_from_slice(&((8 + mvhd_body_len) as u32).to_be_bytes());
        mvhd.extend_from_slice(b"mvhd");
        mvhd.extend_from_slice(&[0, 0, 0, 0]);
        mvhd.extend_from_slice(&created_mac.to_be_bytes());
        mvhd.extend_from_slice(&[0; 12]);
        let mut moov = ((8 + mvhd.len()) as u32).to_be_bytes().to_vec();
        moov.extend_from_slice(b"moov");
        moov.extend_from_slice(&mvhd);
        let mut mdat = 1000u32.to_be_bytes().to_vec();
        mdat.extend_from_slice(b"mdat");
        mdat.resize(1000, 7);
        let mut out = ftyp;
        if moov_at_end {
            out.extend(mdat);
            out.extend(moov);
        } else {
            out.extend(moov);
            out.extend(mdat);
        }
        out
    }

    #[tokio::test]
    async fn mp4() {
        let ts = 1_700_000_000i64;
        for at_end in [false, true] {
            let data = mp4_with_mvhd((ts + MAC_EPOCH_OFFSET) as u32, at_end);
            let len = data.len() as u64;
            let reads = std::cell::Cell::new(0);
            let got = from_mp4(len, |off, n| {
                reads.set(reads.get() + 1);
                let s = off as usize;
                let e = ((off + n) as usize).min(data.len());
                let v = data[s..e].to_vec();
                async move { Ok(v) }
            })
            .await
            .unwrap();
            assert_eq!(got, Some(ts));
            assert!(reads.get() <= 4);
        }
    }

    #[tokio::test]
    async fn mvhd_duration_v0() {
        let mut data = mp4_with_mvhd(3_800_000_000, false);
        // mvhd body: ver/flags, created, modified, timescale, duration.
        let at = data.windows(4).position(|w| w == b"mvhd").unwrap() + 4;
        data[at + 12..at + 16].copy_from_slice(&600u32.to_be_bytes());
        data[at + 16..at + 20].copy_from_slice(&1800u32.to_be_bytes());
        let len = data.len() as u64;
        let m = mp4_header(len, |off, n| {
            let s = off as usize;
            let e = ((off + n) as usize).min(data.len());
            let v = data[s..e].to_vec();
            async move { Ok(v) }
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(m.duration_ms, Some(3000));
        assert!(m.created.is_some());
    }

    #[test]
    fn exif_from_minimal_jpeg() {
        let jpeg = crate::testutil::jpeg_with_exif_date("2023:05:06 07:08:09");
        assert_eq!(from_exif(&jpeg, 0), Some(utc(2023, 5, 6, 7, 8, 9)));
        assert_eq!(from_exif(b"not an image", 0), None);
    }
}
