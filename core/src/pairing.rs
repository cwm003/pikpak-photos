//! Inferred Live Photo pairs: a still and a short video with the same name, taken together.
//! A wrong pair hides a real clip, so every rule here errs towards not pairing.

use crate::naming;
use crate::types::{DateSource, MediaKind};

/// Live Photo motion is ~3 s; anything bigger is treated as a real clip.
pub const MAX_VIDEO_BYTES: u64 = 10 * 1024 * 1024;
/// Applied only when the video's duration is known.
pub const MAX_DURATION_MS: u64 = 5000;

const STILL_EXT: &[&str] = &["heic", "heif", "jpg", "jpeg"];
const VIDEO_EXT: &[&str] = &["mov", "mp4"];

#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: String,
    pub name: String,
    pub kind: MediaKind,
    pub size: u64,
    pub taken_at: Option<i64>,
    pub date_source: Option<DateSource>,
    pub duration_ms: Option<u64>,
}

/// Capture times of a still and its video, |Δ| ≤ 3 s.
pub fn times_match(a: i64, b: i64) -> bool {
    (a - b).abs() <= 3
}

/// `(parent folder, lowercase stem)`: only files sharing it can pair.
pub fn group_key(path: &str, name: &str) -> (String, String) {
    (naming::parent(path), naming::stem(name).to_lowercase())
}

/// A resolved capture time read from the file itself (or a sidecar or the device). File-name dates
/// don't count: a still and video sharing a stem would get the same date from it, so the time
/// check would prove nothing. Modified times are low confidence.
fn confident_time(c: &Candidate) -> Option<i64> {
    match (c.taken_at, c.date_source) {
        (Some(t), Some(src)) if !matches!(src, DateSource::ModifiedTime | DateSource::FileName) => Some(t),
        _ => None,
    }
}

/// Precedence among stills sharing a stem: HEIC/HEIF first, then JPEG.
fn still_rank(c: &Candidate) -> Option<u8> {
    let ext = naming::extension(&c.name);
    STILL_EXT.contains(&ext.as_str()).then_some(if ext.starts_with("hei") { 0 } else { 1 })
}

fn video_ok(c: &Candidate) -> bool {
    VIDEO_EXT.contains(&naming::extension(&c.name).as_str())
        && c.size <= MAX_VIDEO_BYTES
        && c.duration_ms.is_none_or(|d| d <= MAX_DURATION_MS)
}

/// Pairs `(video path, still path)`: same folder and case-insensitive stem, both with a confident
/// capture time, |Δ| ≤ 3 s. Stills are served by precedence, each taking its closest video;
/// a still gets at most one video and a video at most one still.
pub fn infer(stills: &[Candidate], videos: &[Candidate]) -> Vec<(String, String)> {
    type Group<'a> = (Vec<(u8, i64, &'a Candidate)>, Vec<(i64, &'a Candidate)>);
    let mut groups: std::collections::BTreeMap<(String, String), Group> = Default::default();
    for s in stills {
        if let (Some(rank), Some(t)) = (still_rank(s), confident_time(s)) {
            groups.entry(group_key(&s.path, &s.name)).or_default().0.push((rank, t, s));
        }
    }
    for v in videos {
        if let (true, Some(t)) = (video_ok(v), confident_time(v)) {
            groups.entry(group_key(&v.path, &v.name)).or_default().1.push((t, v));
        }
    }
    let mut out = vec![];
    for (_, (mut ss, vs)) in groups {
        if vs.is_empty() {
            continue;
        }
        ss.sort_by(|a, b| (a.0, &a.2.path).cmp(&(b.0, &b.2.path)));
        let mut taken = vec![false; vs.len()];
        for (_, st, s) in ss {
            let best = vs
                .iter()
                .enumerate()
                .filter(|(i, (vt, _))| !taken[*i] && times_match(st, *vt))
                .min_by(|(_, (at, a)), (_, (bt, b))| ((at - st).abs(), &a.path).cmp(&((bt - st).abs(), &b.path)));
            if let Some((i, (_, v))) = best {
                taken[i] = true;
                out.push((v.path.clone(), s.path.clone()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_700_000_000;

    fn cand(path: &str, kind: MediaKind, size: u64, t: Option<i64>, src: Option<DateSource>, dur: Option<u64>) -> Candidate {
        Candidate {
            path: path.into(),
            name: naming::file_name(path).into(),
            kind,
            size,
            taken_at: t,
            date_source: src,
            duration_ms: dur,
        }
    }

    fn still(path: &str, t: i64) -> Candidate {
        cand(path, MediaKind::Photo, 2_000_000, Some(t), Some(DateSource::Exif), None)
    }

    fn video(path: &str, t: i64) -> Candidate {
        cand(path, MediaKind::Video, 3_000_000, Some(t), Some(DateSource::VideoHeader), Some(2900))
    }

    fn pair(v: &str, s: &str) -> (String, String) {
        (v.to_string(), s.to_string())
    }

    #[test]
    fn pairs_same_stem_same_time() {
        let got = infer(&[still("/c/IMG_1.HEIC", T)], &[video("/c/IMG_1.MOV", T + 1)]);
        assert_eq!(got, vec![pair("/c/IMG_1.MOV", "/c/IMG_1.HEIC")]);
    }

    #[test]
    fn inferred_pair_rejects_far_times() {
        let y2019 = 1_556_704_800; // 2019-05-01
        let y2023 = 1_682_935_200; // 2023-05-01
        let got = infer(&[still("/c/IMG_1234.HEIC", y2019)], &[video("/c/IMG_1234.MOV", y2023)]);
        assert!(got.is_empty());
    }

    #[test]
    fn accepts_three_seconds() {
        assert!(times_match(T, T + 3) && times_match(T + 3, T));
        let got = infer(&[still("/c/IMG_1.HEIC", T)], &[video("/c/IMG_1.MOV", T - 3)]);
        assert_eq!(got, vec![pair("/c/IMG_1.MOV", "/c/IMG_1.HEIC")]);
    }

    #[test]
    fn rejects_four_seconds() {
        assert!(!times_match(T, T + 4));
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[video("/c/IMG_1.MOV", T + 4)]).is_empty());
    }

    #[test]
    fn rejects_whole_hour_offset() {
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[video("/c/IMG_1.MOV", T + 3600)]).is_empty());
    }

    #[test]
    fn rejects_mtime_dates() {
        let mut s = still("/c/IMG_1.HEIC", T);
        s.date_source = Some(DateSource::ModifiedTime);
        assert!(infer(&[s], &[video("/c/IMG_1.MOV", T)]).is_empty());
        let mut v = video("/c/IMG_1.MOV", T);
        v.date_source = Some(DateSource::ModifiedTime);
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[v]).is_empty());
    }

    #[test]
    fn rejects_file_name_dates() {
        let (mut s, mut v) = (still("/c/Party 2021-05-01.jpg", T), video("/c/Party 2021-05-01.mp4", T));
        // Positive control: the same files with dates read from their contents pair.
        assert_eq!(infer(&[s.clone()], &[v.clone()]), vec![pair("/c/Party 2021-05-01.mp4", "/c/Party 2021-05-01.jpg")]);
        s.date_source = Some(DateSource::FileName);
        v.date_source = Some(DateSource::FileName);
        v.duration_ms = None;
        assert!(infer(&[s.clone()], &[v.clone()]).is_empty());
        // Either side on a file-name date is enough to refuse.
        assert!(infer(&[s], &[video("/c/Party 2021-05-01.mp4", T)]).is_empty());
        assert!(infer(&[still("/c/Party 2021-05-01.jpg", T)], &[v]).is_empty());
    }

    #[test]
    fn rejects_unresolved_dates() {
        let s = cand("/c/IMG_1.HEIC", MediaKind::Photo, 1, None, None, None);
        assert!(infer(&[s], &[video("/c/IMG_1.MOV", T)]).is_empty());
        let v = cand("/c/IMG_1.MOV", MediaKind::Video, 1, None, None, None);
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[v]).is_empty());
        // A time without a source is not a resolved date either.
        let v = cand("/c/IMG_1.MOV", MediaKind::Video, 1, Some(T), None, None);
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[v]).is_empty());
    }

    #[test]
    fn rejects_big_video() {
        let mut v = video("/c/IMG_1.MOV", T);
        v.size = MAX_VIDEO_BYTES + 1;
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[v.clone()]).is_empty());
        v.size = MAX_VIDEO_BYTES;
        assert_eq!(infer(&[still("/c/IMG_1.HEIC", T)], &[v]).len(), 1);
    }

    #[test]
    fn rejects_long_video() {
        let mut v = video("/c/IMG_1.MOV", T);
        v.duration_ms = Some(5001);
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[v.clone()]).is_empty());
        v.duration_ms = Some(5000);
        assert_eq!(infer(&[still("/c/IMG_1.HEIC", T)], &[v.clone()]).len(), 1);
        v.duration_ms = None;
        assert_eq!(infer(&[still("/c/IMG_1.HEIC", T)], &[v]).len(), 1, "unknown duration may pair");
    }

    #[test]
    fn different_folders_do_not_pair() {
        assert!(infer(&[still("/a/IMG_1.HEIC", T)], &[video("/b/IMG_1.MOV", T)]).is_empty());
        assert!(infer(&[still("/a/IMG_1.HEIC", T)], &[video("/a/sub/IMG_1.MOV", T)]).is_empty());
    }

    #[test]
    fn heic_wins_over_jpg() {
        // The JPEG is closer in time; the HEIC still takes the video, and only one still gets it.
        let got = infer(
            &[still("/c/IMG_1.JPG", T), still("/c/IMG_1.HEIC", T + 2)],
            &[video("/c/IMG_1.MOV", T)],
        );
        assert_eq!(got, vec![pair("/c/IMG_1.MOV", "/c/IMG_1.HEIC")]);
    }

    #[test]
    fn takeout_mp4_pairs() {
        let mut v = video("/t/IMG_9.MP4", T);
        v.duration_ms = None;
        let got = infer(&[still("/t/IMG_9.HEIC", T)], &[v]);
        assert_eq!(got, vec![pair("/t/IMG_9.MP4", "/t/IMG_9.HEIC")]);
    }

    #[test]
    fn suffix_stem_pairs() {
        let got = infer(
            &[still("/c/IMG_1 (2).HEIC", T), still("/c/IMG_1.HEIC", T)],
            &[video("/c/IMG_1 (2).MOV", T)],
        );
        assert_eq!(got, vec![pair("/c/IMG_1 (2).MOV", "/c/IMG_1 (2).HEIC")]);
    }

    #[test]
    fn one_video_per_still_closest_time() {
        let got = infer(
            &[still("/c/img_1.heic", T)],
            &[video("/c/IMG_1.MOV", T + 2), video("/c/IMG_1.mp4", T + 1)],
        );
        assert_eq!(got, vec![pair("/c/IMG_1.mp4", "/c/img_1.heic")]);
    }

    #[test]
    fn other_extensions_do_not_pair() {
        assert!(infer(&[still("/c/IMG_1.PNG", T)], &[video("/c/IMG_1.MOV", T)]).is_empty());
        assert!(infer(&[still("/c/IMG_1.HEIC", T)], &[video("/c/IMG_1.M4V", T)]).is_empty());
    }
}
