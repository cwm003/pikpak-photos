//! End-to-end flow against a real WebDAV server (dav-server on a temp dir).

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use dav_server::{fakels::FakeLs, localfs::LocalFs, DavHandler};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use pikpak_core::*;
use tokio::net::TcpListener;

struct FakePlatform {
    logs: Mutex<Vec<String>>,
}

impl PlatformBridge for FakePlatform {
    fn render_thumbnail(&self, source_path: String, _kind: MediaKind, dest_path: String, _max: u32) -> bool {
        let src = std::fs::read(source_path).unwrap();
        std::fs::write(dest_path, [b"THUMB".as_slice(), &src[..src.len().min(8)]].concat()).is_ok()
    }
    fn render_remote_video_thumbnail(&self, request: HttpRequest, dest_path: String, _max: u32) -> bool {
        assert!(request.headers.contains_key("Authorization"));
        std::fs::write(dest_path, b"VTHUMB").is_ok()
    }
    fn log(&self, message: String) {
        self.logs.lock().unwrap().push(message);
    }
}

async fn start_server(dir: &Path) -> String {
    start_server_limited(dir, Arc::new(AtomicU32::new(0))).await
}

/// Like [`start_server`], but the next `put_429s` PUTs get `429 Too Many Requests` with
/// `Retry-After: 0` (the body is read first, as a real server would).
async fn start_server_limited(dir: &Path, put_429s: Arc<AtomicU32>) -> String {
    let dav = DavHandler::builder()
        .filesystem(LocalFs::new(dir, false, false, false))
        .locksystem(FakeLs::new())
        .build_handler();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let dav = dav.clone();
            let put_429s = put_429s.clone();
            tokio::spawn(async move {
                let _ = http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                            let dav = dav.clone();
                            let put_429s = put_429s.clone();
                            async move {
                                let limited = req.method() == hyper::Method::PUT
                                    && put_429s.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok();
                                if limited {
                                    use http_body_util::BodyExt;
                                    let _ = req.into_body().collect().await;
                                    let resp = hyper::Response::builder()
                                        .status(429)
                                        .header("Retry-After", "0")
                                        .body(dav_server::body::Body::empty())
                                        .unwrap();
                                    return Ok::<_, Infallible>(resp);
                                }
                                Ok::<_, Infallible>(dav.handle(req).await)
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    format!("http://{addr}/")
}

fn write(root: &Path, rel: &str, data: &[u8]) -> PathBuf {
    let p = root.join(rel.trim_start_matches('/'));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, data).unwrap();
    p
}

fn mp4_with_creation(unix: i64) -> Vec<u8> {
    let mac = (unix + 2_082_844_800) as u32;
    let mut ftyp = vec![0, 0, 0, 16];
    ftyp.extend_from_slice(b"ftypisom\0\0\0\0");
    let mut mvhd = 28u32.to_be_bytes().to_vec();
    mvhd.extend_from_slice(b"mvhd\0\0\0\0");
    mvhd.extend_from_slice(&mac.to_be_bytes());
    mvhd.extend_from_slice(&[0; 12]);
    let mut moov = ((8 + mvhd.len()) as u32).to_be_bytes().to_vec();
    moov.extend_from_slice(b"moov");
    moov.extend(mvhd);
    let mut mdat = 4000u32.to_be_bytes().to_vec();
    mdat.extend_from_slice(b"mdat");
    mdat.resize(4000, 1);
    [ftyp, mdat, moov].concat()
}

fn asset(id: &str, name: &str, size: u64, taken: i64) -> LocalAssetInput {
    LocalAssetInput {
        local_id: id.into(),
        file_name: name.into(),
        size,
        kind: if name.ends_with(".mp4") { MediaKind::Video } else { MediaKind::Photo },
        taken_at: taken,
        modified_at: taken,
        companion_of: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn full_flow() {
    let server_dir = tempfile::tempdir().unwrap();
    let app_dir = tempfile::tempdir().unwrap();
    let dev_dir = tempfile::tempdir().unwrap();
    let srv = server_dir.path();

    // Existing PikPak content: a Google Takeout dump in /Camera.
    let exif_jpeg = pikpak_core::testutil::jpeg_with_exif_date("2019:03:04 05:06:07");
    write(srv, "Camera/holiday.jpg", &exif_jpeg);
    write(srv, "Camera/IMG_20250101_101010.jpg", b"jpegish-1");
    write(srv, "Camera/clip.mp4", &mp4_with_creation(1_600_000_000));
    write(srv, "Camera/old scan.png", b"\x89PNG\r\n\x1a\nxxxx");
    write(srv, "Camera/old scan.png.supplemental-metadata.json", br#"{"photoTakenTime":{"timestamp":"1100000000"}}"#);
    write(srv, "Camera/dup_on_phone.jpg", b"same-bytes-as-phone");
    write(srv, "Camera/notes.txt", b"not media");
    // Name clash inside the backup folder with different content.
    write(srv, "PikPak Photos/Phone Camera/IMG_1.jpg", b"different");

    let url = start_server(srv).await;
    let platform = Arc::new(FakePlatform { logs: Mutex::new(vec![]) });
    let engine = Engine::new(app_dir.path().to_string_lossy().into(), "phone-1".into(), 0, platform.clone()).unwrap();

    assert!(!engine.should_run_backup(
        DeviceConditions { on_wifi: true, charging: true, battery_percent: 100, low_power_mode: false },
        true
    )
    .unwrap());
    engine
        .configure_account(AccountConfig { server_url: url, username: "u".into(), password: "p".into() })
        .unwrap();
    engine.test_connection().await.unwrap();

    // Root must not be empty or "/".
    let mut s = engine.settings().unwrap();
    s.root_name = "/".into();
    assert!(engine.update_settings(s.clone()).is_err());
    s.root_name = "PikPak Photos".into();
    engine.update_settings(s).unwrap();

    engine
        .set_backup_folder(BackupFolder {
            local_folder_id: "cam".into(),
            local_name: "Camera".into(),
            remote_name: "Phone Camera".into(),
            enabled: true,
        })
        .unwrap();
    engine
        .set_backup_folder(BackupFolder {
            local_folder_id: "dl".into(),
            local_name: "Download".into(),
            remote_name: "Download".into(),
            enabled: false,
        })
        .unwrap();

    // Timeline source: the Takeout folder.
    assert!(engine.add_scan_root("/".into()).is_err());
    engine.add_scan_root("/Camera".into()).unwrap();
    let rep = engine.scan_remote().await.unwrap();
    assert_eq!(rep.media_files, 6, "{rep:?}"); // 5 in Camera + IMG_1.jpg in backup folder

    let resolved = engine.enrich_dates(100).await.unwrap();
    assert_eq!(resolved, 6);
    let page = engine.timeline(None, 100).unwrap();
    let find = |n: &str| page.items.iter().find(|i| i.file_name == n).cloned().unwrap();
    assert_eq!(find("holiday.jpg").date_source, Some(DateSource::Exif));
    assert_eq!(find("holiday.jpg").taken_at, 1_551_675_967);
    assert_eq!(find("IMG_20250101_101010.jpg").date_source, Some(DateSource::FileName));
    assert_eq!(find("clip.mp4").date_source, Some(DateSource::VideoHeader));
    assert_eq!(find("clip.mp4").taken_at, 1_600_000_000);
    assert_eq!(find("old scan.png").date_source, Some(DateSource::TakeoutSidecar));
    assert_eq!(find("old scan.png").taken_at, 1_100_000_000);
    assert!(page.items.iter().all(|i| i.badge == Badge::CloudOnly));

    // Device inventory.
    let a = write(dev_dir.path(), "a.jpg", b"photo-a-bytes");
    let dup = write(dev_dir.path(), "dup_on_phone.jpg", b"same-bytes-as-phone");
    let img1 = write(dev_dir.path(), "IMG_1.jpg", b"phone IMG_1 content");
    let vid = write(dev_dir.path(), "v.mp4", b"video-bytes");
    let gen = engine.begin_local_sync().unwrap();
    engine
        .add_local_assets(
            "cam".into(),
            gen,
            vec![
                asset("A", "a.jpg", 13, 1_700_000_000),
                asset("D", "dup_on_phone.jpg", 19, 1_700_000_100),
                asset("I", "IMG_1.jpg", 19, 1_700_000_200),
                asset("V", "v.mp4", 11, 1_700_000_300),
            ],
        )
        .unwrap();
    engine.add_local_assets("dl".into(), gen, vec![asset("X", "x.jpg", 5, 1_700_000_400)]).unwrap();
    engine.finish_local_sync("cam".into(), gen).unwrap();
    engine.finish_local_sync("dl".into(), gen).unwrap();

    let st = engine.status().unwrap();
    assert_eq!(st.backed_up, 1, "Takeout duplicate counts as backed up: {st:?}");
    assert_eq!(st.pending, 3, "disabled folder not pending: {st:?}");
    // Video backup off: a video not yet in PikPak leaves the timeline.
    let mut s = engine.settings().unwrap();
    s.backup_videos = false;
    engine.update_settings(s.clone()).unwrap();
    assert!(engine.timeline(None, 100).unwrap().items.iter().all(|i| i.key != "l:V"));
    s.backup_videos = true;
    engine.update_settings(s).unwrap();
    assert!(engine.timeline(None, 100).unwrap().items.iter().any(|i| i.key == "l:V"));

    // Upload.
    let tickets = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(tickets.len(), 3);
    let by_id = |id: &str| tickets.iter().find(|t| t.local_id == id).cloned().unwrap();
    assert_eq!(by_id("A").remote_path, "/PikPak Photos/Phone Camera/a.jpg");
    assert_eq!(by_id("I").remote_path, "/PikPak Photos/Phone Camera/IMG_1 (2).jpg");
    assert_eq!(by_id("A").request.method, "PUT");
    assert!(by_id("A").request.headers.contains_key("Authorization"));
    assert_eq!(engine.status().unwrap().uploading, 3);

    for (id, path) in [("A", &a), ("I", &img1)] {
        let out = engine.execute_upload(by_id(id), path.to_string_lossy().into()).await.unwrap();
        assert_eq!(out, UploadOutcome::Verified, "{id}");
    }
    {
        // Android path: upload from an open descriptor; caller keeps its fd.
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let mut f = std::fs::File::open(&vid).unwrap();
        let mut skip = [0u8; 3];
        f.read_exact(&mut skip).unwrap(); // offset must not matter
        let out = engine.execute_upload_fd(by_id("V"), f.as_raw_fd()).await.unwrap();
        assert_eq!(out, UploadOutcome::Verified);
        drop(f);
        assert_eq!(std::fs::read(srv.join("PikPak Photos/Phone Camera/v.mp4")).unwrap(), b"video-bytes");
    }
    assert_eq!(std::fs::read(srv.join("PikPak Photos/Phone Camera/IMG_1 (2).jpg")).unwrap(), b"phone IMG_1 content");
    assert_eq!(std::fs::read(srv.join("PikPak Photos/Phone Camera/IMG_1.jpg")).unwrap(), b"different");
    let _ = dup;

    let st = engine.status().unwrap();
    assert_eq!((st.pending, st.backed_up, st.uploading), (0, 4, 0), "{st:?}");
    assert!(engine.next_upload_batch(10).await.unwrap().is_empty());

    // Timeline badges.
    let page = engine.timeline(None, 100).unwrap();
    let badge = |k: &str| page.items.iter().find(|i| i.key == k).map(|i| i.badge);
    assert_eq!(badge("l:A"), Some(Badge::BackedUp));
    assert_eq!(badge("l:D"), Some(Badge::BackedUp));
    assert_eq!(badge("l:X"), None, "folder not selected for backup: hidden");
    // Backed-up videos stay when video backup is turned off.
    let mut s = engine.settings().unwrap();
    s.backup_videos = false;
    engine.update_settings(s.clone()).unwrap();
    assert_eq!(engine.timeline(None, 100).unwrap().items.iter().find(|i| i.key == "l:V").map(|i| i.badge), Some(Badge::BackedUp));
    s.backup_videos = true;
    engine.update_settings(s).unwrap();
    // Enabling the folder shows its items again.
    engine
        .set_backup_folder(BackupFolder { local_folder_id: "dl".into(), local_name: "Download".into(), remote_name: "Download".into(), enabled: true })
        .unwrap();
    assert_eq!(engine.timeline(None, 100).unwrap().items.iter().find(|i| i.key == "l:X").map(|i| i.badge), Some(Badge::NotBackedUp));
    engine
        .set_backup_folder(BackupFolder { local_folder_id: "dl".into(), local_name: "Download".into(), remote_name: "Download".into(), enabled: false })
        .unwrap();
    assert_eq!(badge("r:/Camera/holiday.jpg"), Some(Badge::CloudOnly));
    // Linked remote copies are not shown twice.
    assert_eq!(badge("r:/PikPak Photos/Phone Camera/a.jpg"), None);
    assert_eq!(badge("r:/Camera/dup_on_phone.jpg"), None);

    // Paging is stable and complete.
    let mut all = vec![];
    let mut cur = None;
    loop {
        let p = engine.timeline(cur, 3).unwrap();
        all.extend(p.items.into_iter().map(|i| i.key));
        match p.next {
            Some(n) => cur = Some(n),
            None => break,
        }
    }
    assert_eq!(all.len(), page.items.len());

    // Free up space re-checks PikPak: a copy removed outside the app since the last scan must
    // not let the device copy be deleted.
    std::fs::remove_file(srv.join("PikPak Photos/Phone Camera/IMG_1 (2).jpg")).unwrap();
    let plan = engine.cleanup_plan().await.unwrap();
    let mut ids = plan.local_ids.clone();
    ids.sort();
    assert_eq!(ids, vec!["A", "D", "V"]);
    assert_eq!(plan.total_bytes, 13 + 19 + 11);
    assert_eq!(engine.verify_for_delete(vec!["I".into(), "A".into()]).await.unwrap(), vec!["A".to_string()]);
    assert_eq!(engine.status().unwrap().pending, 1, "I goes back to pending");
    let t = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(t.len(), 1);
    assert_eq!(engine.execute_upload(t[0].clone(), img1.to_string_lossy().into()).await.unwrap(), UploadOutcome::Verified);
    let plan = engine.cleanup_plan().await.unwrap();
    assert_eq!(plan.local_ids.len(), 4);
    assert_eq!(plan.total_bytes, 13 + 19 + 19 + 11);
    assert_eq!(engine.confirm_deleted_locally(vec!["A".into(), "D".into()]).unwrap(), 2);
    let page = engine.timeline(None, 100).unwrap();
    assert!(page.items.iter().any(|i| i.key == "r:/PikPak Photos/Phone Camera/a.jpg" && i.badge == Badge::CloudOnly));
    assert!(page.items.iter().all(|i| i.key != "l:A"));

    // Next device scan no longer reports A/D: they must stay deleted, not reappear as pending.
    let gen = engine.begin_local_sync().unwrap();
    engine
        .add_local_assets(
            "cam".into(),
            gen,
            vec![asset("I", "IMG_1.jpg", 19, 1_700_000_200), asset("V", "v.mp4", 11, 1_700_000_300)],
        )
        .unwrap();
    engine.finish_local_sync("cam".into(), gen).unwrap();
    assert_eq!(engine.status().unwrap().pending, 0);

    // Thumbnails: photo via download+render, video via streaming request; shared to PikPak.
    let t = engine.remote_thumbnail("/Camera/holiday.jpg".into()).await.unwrap().unwrap();
    assert!(std::fs::read(&t).unwrap().starts_with(b"THUMB"));
    let tv = engine.remote_thumbnail("/Camera/clip.mp4".into()).await.unwrap().unwrap();
    assert_eq!(std::fs::read(&tv).unwrap(), b"VTHUMB");
    let thumbs: Vec<_> = std::fs::read_dir(srv.join("PikPak Photos/.pikpak-photos/thumbs")).unwrap().collect();
    assert_eq!(thumbs.len(), 2);

    // Shared index lets a fresh install skip date/thumbnail work.
    assert!(engine.push_index().await.unwrap() >= 6);
    let app2 = tempfile::tempdir().unwrap();
    let e2 = Engine::new(app2.path().to_string_lossy().into(), "phone-2".into(), 0, platform.clone()).unwrap();
    e2.configure_account(AccountConfig {
        server_url: engine.remote_request("/".into()).unwrap().url,
        username: "u".into(),
        password: "p".into(),
    })
    .unwrap();
    e2.add_scan_root("/Camera".into()).unwrap();
    e2.scan_remote().await.unwrap();
    assert!(e2.pull_index().await.unwrap() >= 6);
    let p2 = e2.timeline(None, 100).unwrap();
    let h = p2.items.iter().find(|i| i.file_name == "holiday.jpg").unwrap();
    assert_eq!((h.taken_at, h.date_source), (1_551_675_967, Some(DateSource::Exif)));
    let t2 = e2.remote_thumbnail("/Camera/holiday.jpg".into()).await.unwrap().unwrap();
    assert!(std::fs::read(t2).unwrap().starts_with(b"THUMB"));

    // Delete from PikPak (explicit).
    assert!(engine.delete_remote(vec!["/".into()]).await.is_err());
    engine.delete_remote(vec!["/PikPak Photos/Phone Camera/a.jpg".into()]).await.unwrap();
    assert!(!srv.join("PikPak Photos/Phone Camera/a.jpg").exists());
    let page = engine.timeline(None, 100).unwrap();
    assert!(page.items.iter().all(|i| i.key != "r:/PikPak Photos/Phone Camera/a.jpg"));

    // Removing a scan root with '_' must not sweep look-alike paths, nor the backup folder.
    engine.add_scan_root("/Cam_ra".into()).unwrap();
    engine.remove_scan_root("/Cam_ra".into()).unwrap();
    assert!(engine.timeline(None, 100).unwrap().items.iter().any(|i| i.key == "r:/Camera/holiday.jpg"));
    engine.add_scan_root("/PikPak Photos/Phone Camera".into()).unwrap();
    engine.remove_scan_root("/PikPak Photos/Phone Camera".into()).unwrap();
    assert_eq!(engine.status().unwrap().pending, 0);

    // Removed outside the app -> device copy goes back to pending.
    std::fs::remove_file(srv.join("PikPak Photos/Phone Camera/v.mp4")).unwrap();
    engine.scan_remote().await.unwrap();
    assert_eq!(engine.status().unwrap().pending, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduling_rules() {
    let app_dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        app_dir.path().to_string_lossy().into(),
        "d".into(),
        0,
        Arc::new(FakePlatform { logs: Mutex::new(vec![]) }),
    )
    .unwrap();
    engine
        .configure_account(AccountConfig { server_url: "https://example.com".into(), username: "u".into(), password: "p".into() })
        .unwrap();
    let c = |wifi, charging, batt, low| DeviceConditions { on_wifi: wifi, charging, battery_percent: batt, low_power_mode: low };
    assert!(engine.should_run_backup(c(true, false, 80, false), false).unwrap());
    assert!(!engine.should_run_backup(c(false, true, 80, false), false).unwrap(), "wifi only by default");
    assert!(!engine.should_run_backup(c(true, false, 10, false), false).unwrap(), "low battery");
    assert!(engine.should_run_backup(c(true, true, 10, false), false).unwrap(), "charging overrides battery");
    assert!(!engine.should_run_backup(c(true, false, 80, true), false).unwrap(), "low power mode");
    assert!(engine.should_run_backup(c(false, false, 5, true), true).unwrap(), "manual always runs");
    let mut s = engine.settings().unwrap();
    assert_eq!(s.schedule_time_minutes, 120, "daily at 02:00 by default");
    assert!(!s.backup_new_media);
    s.charging_only = true;
    s.schedule_time_minutes = 23 * 60 + 30;
    s.backup_new_media = true;
    engine.update_settings(s).unwrap();
    let s = engine.settings().unwrap();
    assert_eq!(s.schedule_time_minutes, 23 * 60 + 30);
    assert!(s.backup_new_media);
    assert!(!engine.should_run_backup(c(true, false, 80, false), false).unwrap());
    assert!(engine.should_run_backup(c(true, true, 5, false), false).unwrap(), "battery limit unused while charging");
    let mut bad = engine.settings().unwrap();
    bad.schedule_time_minutes = 24 * 60;
    assert!(engine.update_settings(bad).is_err());
}

/// iOS Live Photo: photo + paired video. Both must be in PikPak before the photo can be freed.
#[tokio::test(flavor = "multi_thread")]
async fn live_photo_pairs() {
    let server_dir = tempfile::tempdir().unwrap();
    let app_dir = tempfile::tempdir().unwrap();
    let dev_dir = tempfile::tempdir().unwrap();
    let srv = server_dir.path();
    // Name clash: the pair must move to "IMG_5 (2).*" together.
    write(srv, "PikPak Photos/Cam/IMG_5.HEIC", b"someone else's photo");

    let url = start_server(srv).await;
    let engine = Engine::new(
        app_dir.path().to_string_lossy().into(),
        "iphone".into(),
        0,
        Arc::new(FakePlatform { logs: Mutex::new(vec![]) }),
    )
    .unwrap();
    engine
        .configure_account(AccountConfig { server_url: url, username: "u".into(), password: "p".into() })
        .unwrap();
    let mut s = engine.settings().unwrap();
    s.backup_videos = false; // the Live Photo video still goes: it is part of the photo
    engine.update_settings(s).unwrap();
    engine
        .set_backup_folder(BackupFolder { local_folder_id: "lib".into(), local_name: "All".into(), remote_name: "Cam".into(), enabled: true })
        .unwrap();

    let heic = write(dev_dir.path(), "IMG_5.HEIC", b"live-photo-still");
    let mov = write(dev_dir.path(), "IMG_5.MOV", b"live-photo-motion-video");
    let still = asset("L", "IMG_5.HEIC", 16, 1_700_000_000);
    let motion = LocalAssetInput {
        kind: MediaKind::Video,
        companion_of: Some("L".into()),
        ..asset("L#live", "IMG_5.MOV", 23, 1_700_000_000)
    };
    let gen = engine.begin_local_sync().unwrap();
    // Companion reported first on purpose: upload order must still put the photo first.
    engine.add_local_assets("lib".into(), gen, vec![motion.clone(), still.clone()]).unwrap();
    engine.finish_local_sync("lib".into(), gen).unwrap();

    let st = engine.status().unwrap();
    assert_eq!(st.total_local, 1, "a Live Photo is one item: {st:?}");
    let page = engine.timeline(None, 50).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].file_name, "IMG_5.HEIC");

    let tickets = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(tickets.len(), 2);
    assert_eq!(tickets[0].local_id, "L");
    assert_eq!(tickets[0].remote_path, "/PikPak Photos/Cam/IMG_5 (2).HEIC");
    assert_eq!(tickets[1].remote_path, "/PikPak Photos/Cam/IMG_5 (2).MOV", "video follows the photo's name");

    // Only the still uploaded: not safe to free yet, and the item doesn't look backed up.
    assert_eq!(engine.execute_upload(tickets[0].clone(), heic.to_string_lossy().into()).await.unwrap(), UploadOutcome::Verified);
    engine.mark_upload_failed("L#live".into(), "network".into()).unwrap();
    assert!(engine.cleanup_plan().await.unwrap().local_ids.is_empty());
    assert!(engine.verify_for_delete(vec!["L".into()]).await.unwrap().is_empty());
    assert_eq!(engine.timeline(None, 50).unwrap().items[0].badge, Badge::Failed);
    assert!(engine.timeline(None, 50).unwrap().items[0].motion);
    let st = engine.status().unwrap();
    assert_eq!((st.pending, st.failed), (1, 1), "one Live Photo waiting, not two files: {st:?}");

    // A failed file waits out a cooldown before it is picked again.
    assert!(engine.next_upload_batch(10).await.unwrap().is_empty());
    age_failures(app_dir.path());
    let t = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].remote_path, "/PikPak Photos/Cam/IMG_5 (2).MOV");
    assert_eq!(engine.execute_upload(t[0].clone(), mov.to_string_lossy().into()).await.unwrap(), UploadOutcome::Verified);
    assert_eq!(engine.timeline(None, 50).unwrap().items[0].badge, Badge::BackedUp);
    let plan = engine.cleanup_plan().await.unwrap();
    assert_eq!(plan.local_ids, vec!["L".to_string()], "only the photo id; deleting it removes the video too");
    assert_eq!(plan.total_bytes, 16 + 23, "photo + video are freed");

    // Video removed from PikPak behind our back: blocked again, video re-queued.
    std::fs::remove_file(srv.join("PikPak Photos/Cam/IMG_5 (2).MOV")).unwrap();
    assert!(engine.verify_for_delete(vec!["L".into()]).await.unwrap().is_empty());
    let t = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].remote_path, "/PikPak Photos/Cam/IMG_5 (2).MOV");
    engine.execute_upload(t[0].clone(), mov.to_string_lossy().into()).await.unwrap();
    assert_eq!(engine.verify_for_delete(vec!["L".into()]).await.unwrap(), vec!["L".to_string()]);

    // Freed: the timeline shows one PikPak item, not photo + stray video.
    engine.confirm_deleted_locally(vec!["L".into()]).unwrap();
    let page = engine.timeline(None, 50).unwrap();
    let names: Vec<_> = page.items.iter().map(|i| (i.file_name.clone(), i.badge)).collect();
    assert_eq!(names, vec![("IMG_5 (2).HEIC".to_string(), Badge::CloudOnly)]);

    // Deleting the photo from PikPak takes its video along.
    engine.delete_remote(vec!["/PikPak Photos/Cam/IMG_5 (2).HEIC".into()]).await.unwrap();
    assert!(!srv.join("PikPak Photos/Cam/IMG_5 (2).HEIC").exists());
    assert!(!srv.join("PikPak Photos/Cam/IMG_5 (2).MOV").exists());
    assert!(srv.join("PikPak Photos/Cam/IMG_5.HEIC").exists(), "unrelated file untouched");

    // Second Live Photo: Live turned off on the phone after backup, so the video leaves the device.
    let heic6 = write(dev_dir.path(), "IMG_6.HEIC", b"second-still");
    let mov6 = write(dev_dir.path(), "IMG_6.MOV", b"second-motion");
    let still6 = asset("M", "IMG_6.HEIC", 12, 1_700_000_100);
    let motion6 = LocalAssetInput { kind: MediaKind::Video, companion_of: Some("M".into()), ..asset("M#live", "IMG_6.MOV", 13, 1_700_000_100) };
    let gen = engine.begin_local_sync().unwrap();
    engine.add_local_assets("lib".into(), gen, vec![still6.clone(), motion6]).unwrap();
    engine.finish_local_sync("lib".into(), gen).unwrap();
    for t in engine.next_upload_batch(10).await.unwrap() {
        let f = if t.local_id == "M" { &heic6 } else { &mov6 };
        assert_eq!(engine.execute_upload(t, f.to_string_lossy().into()).await.unwrap(), UploadOutcome::Verified);
    }
    let gen = engine.begin_local_sync().unwrap();
    engine.add_local_assets("lib".into(), gen, vec![still6]).unwrap();
    engine.finish_local_sync("lib".into(), gen).unwrap();
    let plan = engine.cleanup_plan().await.unwrap();
    assert_eq!(plan.local_ids, vec!["M".to_string()], "a video no longer on the phone doesn't block the photo");
    assert_eq!(plan.total_bytes, 12);
    engine.confirm_deleted_locally(vec!["M".into()]).unwrap();

    // The video is then deleted in the PikPak web app; deleting the photo here must still work.
    std::fs::remove_file(srv.join("PikPak Photos/Cam/IMG_6.MOV")).unwrap();
    engine.scan_remote().await.unwrap();
    engine.delete_remote(vec!["/PikPak Photos/Cam/IMG_6.HEIC".into()]).await.unwrap();
    assert!(!srv.join("PikPak Photos/Cam/IMG_6.HEIC").exists());
    let names: Vec<_> = engine.timeline(None, 50).unwrap().items.into_iter().map(|i| i.file_name).collect();
    assert_eq!(names, vec!["IMG_5.HEIC".to_string()], "only the unrelated file is left");
}

/// Takeout Live Photo (HEIC + MP4 taken together) shows as one tile; a same-named clip from
/// another year stays its own tile.
#[tokio::test(flavor = "multi_thread")]
async fn takeout_live_pair_hidden_and_clip_kept() {
    use chrono::TimeZone;
    let server_dir = tempfile::tempdir().unwrap();
    let app_dir = tempfile::tempdir().unwrap();
    let srv = server_dir.path();
    // The engine runs at UTC+0 and the EXIF date has no offset, so it reads as UTC like mvhd.
    let utc = |y, mo, d, h| chrono::Utc.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap().timestamp();
    let jpeg = pikpak_core::testutil::jpeg_with_exif_date;
    write(srv, "Takeout/Camera/IMG_9.HEIC", &jpeg("2021:05:01 10:00:00"));
    write(srv, "Takeout/Camera/IMG_9.MP4", &mp4_with_creation(utc(2021, 5, 1, 10)));
    write(srv, "Takeout/Camera/IMG_1234.HEIC", &jpeg("2019:05:01 10:00:00"));
    write(srv, "Takeout/Camera/IMG_1234.MOV", &mp4_with_creation(utc(2023, 5, 1, 10)));

    let url = start_server(srv).await;
    let engine = Engine::new(
        app_dir.path().to_string_lossy().into(),
        "phone".into(),
        0,
        Arc::new(FakePlatform { logs: Mutex::new(vec![]) }),
    )
    .unwrap();
    engine
        .configure_account(AccountConfig { server_url: url, username: "u".into(), password: "p".into() })
        .unwrap();
    engine.add_scan_root("/Takeout".into()).unwrap();
    engine.scan_remote().await.unwrap();
    let names = || {
        let mut v: Vec<String> = engine.timeline(None, 100).unwrap().items.into_iter().map(|i| i.file_name).collect();
        v.sort();
        v
    };
    // No dates yet: nothing pairs.
    assert_eq!(names(), ["IMG_1234.HEIC", "IMG_1234.MOV", "IMG_9.HEIC", "IMG_9.MP4"]);

    assert_eq!(engine.enrich_dates(100).await.unwrap(), 4);
    assert_eq!(names(), ["IMG_1234.HEIC", "IMG_1234.MOV", "IMG_9.HEIC"]);
    let motion_of = |n: &str| engine.timeline(None, 100).unwrap().items.into_iter().find(|i| i.file_name == n).unwrap().motion;
    assert!(motion_of("IMG_9.HEIC"));
    assert!(!motion_of("IMG_1234.HEIC"));

    // A rescan recomputes the same pairs.
    engine.scan_remote().await.unwrap();
    assert_eq!(names(), ["IMG_1234.HEIC", "IMG_1234.MOV", "IMG_9.HEIC"]);
    assert!(motion_of("IMG_9.HEIC"));

    // Deleting the photo with a same-named but unpaired clip leaves the clip alone.
    engine.delete_remote(vec!["/Takeout/Camera/IMG_1234.HEIC".into()]).await.unwrap();
    assert!(srv.join("Takeout/Camera/IMG_1234.MOV").exists());
    assert!(!srv.join("Takeout/Camera/IMG_1234.HEIC").exists());
    // A paired video goes with its photo.
    engine.delete_remote(vec!["/Takeout/Camera/IMG_9.HEIC".into()]).await.unwrap();
    assert!(!srv.join("Takeout/Camera/IMG_9.MP4").exists());
    assert!(!srv.join("Takeout/Camera/IMG_9.HEIC").exists());
}

/// An explicit Live Photo pair (still matched to a Takeout file, clip uploaded by the app) that
/// inference cannot see reaches a second phone through the sidecar index.
#[tokio::test(flavor = "multi_thread")]
async fn second_phone_gets_explicit_pair() {
    let server_dir = tempfile::tempdir().unwrap();
    let dev_dir = tempfile::tempdir().unwrap();
    let srv = server_dir.path();
    // No EXIF date: inference can never pair this file.
    write(srv, "Takeout/Camera/IMG_1.HEIC", b"live-photo-still");
    let url = start_server(srv).await;
    let account = || AccountConfig { server_url: url.clone(), username: "u".into(), password: "p".into() };
    let new_engine = |dir: &Path, id: &str| {
        let e = Engine::new(
            dir.to_string_lossy().into(),
            id.into(),
            0,
            Arc::new(FakePlatform { logs: Mutex::new(vec![]) }),
        )
        .unwrap();
        e.configure_account(account()).unwrap();
        e
    };

    let app1 = tempfile::tempdir().unwrap();
    let one = new_engine(app1.path(), "phone-1");
    one.set_backup_folder(BackupFolder { local_folder_id: "lib".into(), local_name: "All".into(), remote_name: "Cam".into(), enabled: true })
        .unwrap();
    one.add_scan_root("/Takeout".into()).unwrap();
    let mov = write(dev_dir.path(), "IMG_1.MOV", b"live-photo-motion-video");
    let still = asset("L", "IMG_1.HEIC", 16, 1_700_000_000);
    let motion = LocalAssetInput {
        kind: MediaKind::Video,
        companion_of: Some("L".into()),
        ..asset("L#live", "IMG_1.MOV", 23, 1_700_000_000)
    };
    let gen = one.begin_local_sync().unwrap();
    one.add_local_assets("lib".into(), gen, vec![still, motion]).unwrap();
    one.finish_local_sync("lib".into(), gen).unwrap();
    one.scan_remote().await.unwrap(); // the still matches the Takeout file
    let t = one.next_upload_batch(10).await.unwrap();
    assert_eq!(t.len(), 1, "only the clip uploads: {t:?}");
    assert_eq!(t[0].remote_path, "/PikPak Photos/Cam/IMG_1.MOV");
    assert_eq!(one.execute_upload(t[0].clone(), mov.to_string_lossy().into()).await.unwrap(), UploadOutcome::Verified);
    one.push_index().await.unwrap();

    let app2 = tempfile::tempdir().unwrap();
    let two = new_engine(app2.path(), "phone-2");
    two.add_scan_root("/Takeout".into()).unwrap();
    two.scan_remote().await.unwrap();
    assert!(two.pull_index().await.unwrap() > 0);
    let items = two.timeline(None, 100).unwrap().items;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].file_name, "IMG_1.HEIC");
    assert!(items[0].motion);

    two.delete_remote(vec!["/Takeout/Camera/IMG_1.HEIC".into()]).await.unwrap();
    assert!(!srv.join("Takeout/Camera/IMG_1.HEIC").exists());
    assert!(!srv.join("PikPak Photos/Cam/IMG_1.MOV").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_dates_survive_fetch_errors_and_missing_device_dates() {
    let server_dir = tempfile::tempdir().unwrap();
    let app_dir = tempfile::tempdir().unwrap();
    let srv = server_dir.path();
    let exif_jpeg = pikpak_core::testutil::jpeg_with_exif_date("2019:03:04 05:06:07");
    write(srv, "Camera/ok.jpg", &exif_jpeg);
    write(srv, "Camera/flaky.jpg", &exif_jpeg);

    let url = start_server(srv).await;
    let platform = Arc::new(FakePlatform { logs: Mutex::new(vec![]) });
    let engine = Engine::new(app_dir.path().to_string_lossy().into(), "phone-1".into(), 0, platform).unwrap();
    engine
        .configure_account(AccountConfig { server_url: url, username: "u".into(), password: "p".into() })
        .unwrap();
    engine.add_scan_root("/Camera".into()).unwrap();
    engine.scan_remote().await.unwrap();

    // A read that fails must not pin the item to its upload/modified time.
    std::fs::remove_file(srv.join("Camera/flaky.jpg")).unwrap();
    assert_eq!(engine.enrich_dates(100).await.unwrap(), 1);
    let page = engine.timeline(None, 100).unwrap();
    let find = |p: &TimelinePage, n: &str| p.items.iter().find(|i| i.file_name == n).cloned().unwrap();
    assert_eq!(find(&page, "ok.jpg").date_source, Some(DateSource::Exif));
    assert_eq!(find(&page, "flaky.jpg").date_source, None);

    // Once the file is readable again, the next pass resolves it.
    write(srv, "Camera/flaky.jpg", &exif_jpeg);
    assert_eq!(engine.enrich_dates(100).await.unwrap(), 1);
    let page = engine.timeline(None, 100).unwrap();
    assert_eq!(find(&page, "flaky.jpg").date_source, Some(DateSource::Exif));
    assert_eq!(find(&page, "flaky.jpg").taken_at, 1_551_675_967);
    assert_eq!(engine.enrich_dates(100).await.unwrap(), 0);

    // Device items whose platform had no capture date (taken == modified) use the file name date.
    engine
        .set_backup_folder(BackupFolder {
            local_folder_id: "wa".into(),
            local_name: "WhatsApp Images".into(),
            remote_name: "WhatsApp Images".into(),
            enabled: true,
        })
        .unwrap();
    let gen = engine.begin_local_sync().unwrap();
    let mut real = asset("R", "IMG-20200202-WA0002.jpg", 5, 1_600_000_000);
    real.modified_at = 1_700_000_000; // platform gave a real capture date: keep it
    engine
        .add_local_assets("wa".into(), gen, vec![asset("W", "IMG-20240101-WA0001.jpg", 5, 1_750_000_000), real])
        .unwrap();
    engine.finish_local_sync("wa".into(), gen).unwrap();
    let page = engine.timeline(None, 100).unwrap();
    assert_eq!(find(&page, "IMG-20240101-WA0001.jpg").taken_at, 1_704_110_400); // 2024-01-01 12:00 UTC
    assert_eq!(find(&page, "IMG-20200202-WA0002.jpg").taken_at, 1_600_000_000);
}

fn new_viewer_engine(app: &Path, cache: &Path, url: &str) -> Arc<Engine> {
    let engine = Engine::new(
        app.to_string_lossy().into(),
        "phone".into(),
        0,
        Arc::new(FakePlatform { logs: Mutex::new(vec![]) }),
    )
    .unwrap();
    engine.set_cache_dir(cache.to_string_lossy().into()).unwrap();
    engine
        .configure_account(AccountConfig { server_url: url.into(), username: "u".into(), password: "p".into() })
        .unwrap();
    engine
}

fn motion_of(engine: &Engine, name: &str) -> bool {
    engine.timeline(None, 100).unwrap().items.into_iter().find(|i| i.file_name == name).unwrap().motion
}

#[tokio::test(flavor = "multi_thread")]
async fn motion_video_for_pair() {
    use chrono::TimeZone;
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let utc = chrono::Utc.with_ymd_and_hms(2021, 5, 1, 10, 0, 0).unwrap().timestamp();
    let clip = mp4_with_creation(utc);
    write(srv, "Takeout/Camera/IMG_9.HEIC", &pikpak_core::testutil::jpeg_with_exif_date("2021:05:01 10:00:00"));
    write(srv, "Takeout/Camera/IMG_9.MP4", &clip);
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine.add_scan_root("/Takeout".into()).unwrap();
    engine.scan_remote().await.unwrap();
    engine.enrich_dates(100).await.unwrap();

    let p = engine.motion_video("/Takeout/Camera/IMG_9.HEIC".into()).await.unwrap().expect("paired video");
    assert!(p.starts_with(cache_dir.path().join("motion").to_str().unwrap()), "{p}");
    assert_eq!(std::fs::read(&p).unwrap(), clip);
}

#[tokio::test(flavor = "multi_thread")]
async fn motion_video_for_embedded() {
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let clip = mp4_with_creation(1_600_000_000);
    let name = "PXL_20230101_101010123.MP.jpg";
    write(srv, &format!("PikPak Photos/Cam/{name}"), &pikpak_core::testutil::jpeg_with_motion(5000, &clip, pikpak_core::testutil::XmpStyle::Container));
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine.scan_remote().await.unwrap();
    engine.enrich_dates(10).await.unwrap();
    assert!(motion_of(&engine, name));

    let p = engine.motion_video(format!("/PikPak Photos/Cam/{name}")).await.unwrap().expect("embedded video");
    assert!(p.ends_with(".mp4"), "{p}");
    assert_eq!(std::fs::read(&p).unwrap(), clip);
}

#[tokio::test(flavor = "multi_thread")]
async fn motion_video_probes_unchecked_photo() {
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let clip = mp4_with_creation(1_600_000_000);
    // No name hint, so enrichment never probes it; the viewer does.
    write(srv, "PikPak Photos/Cam/plain.jpg", &pikpak_core::testutil::jpeg_with_motion(5000, &clip, pikpak_core::testutil::XmpStyle::MicroVideo));
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine.scan_remote().await.unwrap();
    let p = engine.motion_video("/PikPak Photos/Cam/plain.jpg".into()).await.unwrap().expect("embedded video");
    assert_eq!(std::fs::read(&p).unwrap(), clip);
    assert!(motion_of(&engine, "plain.jpg"));
}

#[tokio::test(flavor = "multi_thread")]
async fn motion_video_none_for_bad_offset() {
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let clip = mp4_with_creation(1_600_000_000);
    let name = "PXL_20230101_101010123.MP.jpg";
    // XMP says the video is 10 bytes shorter than what is appended: the offset misses `ftyp`.
    let mut bytes = pikpak_core::testutil::jpeg_with_motion(5000, &clip, pikpak_core::testutil::XmpStyle::Container);
    bytes.extend_from_slice(&[0; 10]);
    write(srv, &format!("PikPak Photos/Cam/{name}"), &bytes);
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine.scan_remote().await.unwrap();
    engine.enrich_dates(10).await.unwrap();
    assert!(!motion_of(&engine, name));
    assert_eq!(engine.motion_video(format!("/PikPak Photos/Cam/{name}")).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_original_caches_and_probes() {
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let clip = mp4_with_creation(1_600_000_000);
    let bytes = pikpak_core::testutil::jpeg_with_motion(5000, &clip, pikpak_core::testutil::XmpStyle::Container);
    let file = write(srv, "PikPak Photos/Cam/Shot.JPG", &bytes);
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine.scan_remote().await.unwrap();

    let path = "/PikPak Photos/Cam/Shot.JPG".to_string();
    let p = engine.remote_original(path.clone()).await.unwrap();
    assert!(p.starts_with(cache_dir.path().join("view").to_str().unwrap()), "{p}");
    assert!(p.ends_with(".jpg"), "extension is lowercased: {p}");
    assert_eq!(std::fs::read(&p).unwrap(), bytes);
    assert!(motion_of(&engine, "Shot.JPG"), "the download probed the photo");

    // Served from the cache: the server no longer has it.
    std::fs::remove_file(file).unwrap();
    assert_eq!(engine.remote_original(path.clone()).await.unwrap(), p);
    // The embedded video comes out of the cached original.
    let m = engine.motion_video(path).await.unwrap().unwrap();
    assert_eq!(std::fs::read(m).unwrap(), clip);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn motion_video_fd_reads_local_file() {
    use std::os::fd::AsRawFd;
    let (app_dir, cache_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clip = mp4_with_creation(1_600_000_000);
    let bytes = pikpak_core::testutil::jpeg_with_motion(5000, &clip, pikpak_core::testutil::XmpStyle::Container);
    let file = write(dev_dir.path(), "MVIMG_1.jpg", &bytes);
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), "http://127.0.0.1:9/");
    engine
        .set_backup_folder(BackupFolder { local_folder_id: "cam".into(), local_name: "Camera".into(), remote_name: "Cam".into(), enabled: true })
        .unwrap();
    let gen = engine.begin_local_sync().unwrap();
    engine.add_local_assets("cam".into(), gen, vec![asset("L1", "MVIMG_1.jpg", bytes.len() as u64, 1_700_000_000)]).unwrap();
    engine.finish_local_sync("cam".into(), gen).unwrap();

    let f = std::fs::File::open(&file).unwrap();
    let p = engine.motion_video_fd("L1".into(), f.as_raw_fd()).await.unwrap().expect("embedded video");
    assert_eq!(std::fs::read(&p).unwrap(), clip);
    assert!(motion_of(&engine, "MVIMG_1.jpg"), "offset stored on the device item");

    // A plain photo has none.
    let plain = write(dev_dir.path(), "plain.jpg", &pikpak_core::testutil::jpeg_with_exif_date("2020:01:01 00:00:00"));
    let f = std::fs::File::open(plain).unwrap();
    assert_eq!(engine.motion_video_fd("L2".into(), f.as_raw_fd()).await.unwrap(), None);
}

/// Save to device puts a copy in a backup folder; it must match the PikPak original, not re-upload.
#[tokio::test(flavor = "multi_thread")]
async fn saved_copy_is_matched_not_reuploaded() {
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let bytes = pikpak_core::testutil::jpeg_with_exif_date("2021:05:01 10:00:00");
    write(srv, "Takeout/Camera/IMG_7.HEIC", &bytes);
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine
        .set_backup_folder(BackupFolder { local_folder_id: "lib".into(), local_name: "Library".into(), remote_name: "Library".into(), enabled: true })
        .unwrap();
    engine.add_scan_root("/Takeout".into()).unwrap();
    engine.scan_remote().await.unwrap();
    engine.enrich_dates(10).await.unwrap();

    let gen = engine.begin_local_sync().unwrap();
    engine.add_local_assets("lib".into(), gen, vec![asset("S", "IMG_7.HEIC", bytes.len() as u64, 1_619_863_200)]).unwrap();
    engine.finish_local_sync("lib".into(), gen).unwrap();

    let items = engine.timeline(None, 100).unwrap().items;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].badge, Badge::BackedUp);
    assert!(engine.next_upload_batch(10).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_remote_original_calls_share_one_intact_file() {
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    write(srv, "PikPak Photos/Cam/big.jpg", &bytes);
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine.scan_remote().await.unwrap();
    let path = "/PikPak Photos/Cam/big.jpg".to_string();
    let (a, b, c) = tokio::join!(
        engine.remote_original(path.clone()),
        engine.remote_original(path.clone()),
        engine.remote_original(path.clone())
    );
    let (a, b, c) = (a.unwrap(), b.unwrap(), c.unwrap());
    assert_eq!(a, b);
    assert_eq!(a, c);
    assert_eq!(std::fs::read(&a).unwrap(), bytes);
    let names: Vec<_> = std::fs::read_dir(cache_dir.path().join("view")).unwrap().collect();
    assert_eq!(names.len(), 1, "no temp files left: {names:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn short_download_leaves_no_cache_file() {
    let (server_dir, app_dir, cache_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srv = server_dir.path();
    let file = write(srv, "PikPak Photos/Cam/cut.jpg", &[7u8; 5000]);
    let url = start_server(srv).await;
    let engine = new_viewer_engine(app_dir.path(), cache_dir.path(), &url);
    engine.scan_remote().await.unwrap();
    std::fs::write(file, [7u8; 100]).unwrap(); // server copy no longer matches the indexed size
    assert!(engine.remote_original("/PikPak Photos/Cam/cut.jpg".into()).await.is_err());
    let left: Vec<_> = std::fs::read_dir(cache_dir.path().join("view")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Pretend the cooldown on failed uploads has passed.
fn age_failures(app: &Path) {
    let c = rusqlite::Connection::open(app.join("index.sqlite")).unwrap();
    c.execute("UPDATE local_assets SET updated_at=updated_at-3600 WHERE state='failed'", []).unwrap();
}

fn attempts(app: &Path, id: &str) -> (String, i64) {
    let c = rusqlite::Connection::open(app.join("index.sqlite")).unwrap();
    c.query_row("SELECT state, attempts FROM local_assets WHERE local_id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
}

async fn one_photo_backup(srv: &Path, app: &Path, put_429s: Arc<AtomicU32>) -> (Arc<Engine>, UploadTicket) {
    one_photo_backup_at(start_server_limited(srv, put_429s).await, app).await
}

async fn one_photo_backup_at(url: String, app: &Path) -> (Arc<Engine>, UploadTicket) {
    let engine = Engine::new(
        app.to_string_lossy().into(),
        "phone".into(),
        0,
        Arc::new(FakePlatform { logs: Mutex::new(vec![]) }),
    )
    .unwrap();
    engine
        .configure_account(AccountConfig { server_url: url, username: "u".into(), password: "p".into() })
        .unwrap();
    engine
        .set_backup_folder(BackupFolder { local_folder_id: "lib".into(), local_name: "Camera".into(), remote_name: "Camera".into(), enabled: true })
        .unwrap();
    let gen = engine.begin_local_sync().unwrap();
    engine.add_local_assets("lib".into(), gen, vec![asset("P", "IMG_1.JPG", 9, 1_700_000_000)]).unwrap();
    engine.finish_local_sync("lib".into(), gen).unwrap();
    let mut t = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(t.len(), 1);
    (engine, t.remove(0))
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limited_upload_waits_and_retries() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let put_429s = Arc::new(AtomicU32::new(2));
    let (engine, ticket) = one_photo_backup(server_dir.path(), app_dir.path(), put_429s.clone()).await;
    let file = write(dev_dir.path(), "IMG_1.JPG", b"123456789");

    let out = engine.execute_upload(ticket, file.to_string_lossy().into()).await.unwrap();
    assert_eq!(out, UploadOutcome::Verified);
    assert_eq!(put_429s.load(Ordering::SeqCst), 0, "both 429s were met and retried past");
    assert_eq!(std::fs::read(server_dir.path().join("PikPak Photos/Camera/IMG_1.JPG")).unwrap(), b"123456789");
    assert_eq!(attempts(app_dir.path(), "P"), ("verified".into(), 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limited_upload_is_not_an_attempt_and_cools_down() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let put_429s = Arc::new(AtomicU32::new(u32::MAX));
    let (engine, ticket) = one_photo_backup(server_dir.path(), app_dir.path(), put_429s.clone()).await;
    let file = write(dev_dir.path(), "IMG_1.JPG", b"123456789");

    let out = engine.execute_upload(ticket, file.to_string_lossy().into()).await.unwrap();
    assert_eq!(out, UploadOutcome::Failed);
    assert_eq!(attempts(app_dir.path(), "P"), ("failed".into(), 0), "a rate limit does not use up an attempt");
    // Not picked again straight away, so a backup run ends instead of hammering the server.
    assert!(engine.next_upload_batch(10).await.unwrap().is_empty());

    // Later, with the limit lifted, it goes up.
    age_failures(app_dir.path());
    put_429s.store(0, Ordering::SeqCst);
    let t = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(t.len(), 1);
    assert_eq!(engine.execute_upload(t[0].clone(), file.to_string_lossy().into()).await.unwrap(), UploadOutcome::Verified);
}

fn plain_http() -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::new()
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
    v.sort();
    v
}

/// A server that cuts the connection partway through the next `drops` PUTs, as when the phone
/// moves from mobile data to Wi-Fi. Returns its URL and the path of every PUT it saw.
async fn start_server_dropping(dir: &Path, drops: Arc<AtomicU32>) -> (String, Arc<Mutex<Vec<String>>>) {
    let dav = DavHandler::builder()
        .filesystem(LocalFs::new(dir, false, false, false))
        .locksystem(FakeLs::new())
        .build_handler();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let puts = Arc::new(Mutex::new(vec![]));
    let seen = puts.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (dav, drops, seen) = (dav.clone(), drops.clone(), seen.clone());
            tokio::spawn(async move {
                let service = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let (dav, drops, seen) = (dav.clone(), drops.clone(), seen.clone());
                    async move {
                        if req.method() == hyper::Method::PUT {
                            seen.lock().unwrap().push(req.uri().path().to_string());
                            if drops.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                                // A service error makes hyper close the connection with no response.
                                return Err(std::io::Error::other("connection cut"));
                            }
                        }
                        Ok(dav.handle(req).await)
                    }
                });
                let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
            });
        }
    });
    (format!("http://{addr}/"), puts)
}

/// PikPak holds the name of an interrupted PUT, so the retry must use a new temporary name.
#[tokio::test(flavor = "multi_thread")]
async fn dropped_connection_is_retried_under_a_new_temp_name() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, puts) = start_server_dropping(server_dir.path(), Arc::new(AtomicU32::new(1))).await;
    let (engine, ticket) = one_photo_backup_at(url, app_dir.path()).await;
    let file = write(dev_dir.path(), "IMG_1.JPG", b"123456789");

    let out = engine.execute_upload(ticket, file.to_string_lossy().into()).await.unwrap();
    assert_eq!(out, UploadOutcome::Verified);
    let puts = puts.lock().unwrap().clone();
    assert_eq!(puts.len(), 2, "{puts:?}");
    assert_ne!(puts[0], puts[1], "the interrupted name must not be used again");
    let cam = server_dir.path().join("PikPak Photos/Camera");
    assert_eq!(names_in(&cam), vec!["IMG_1.JPG"], "no temp file left behind");
    assert_eq!(std::fs::read(cam.join("IMG_1.JPG")).unwrap(), b"123456789");
    assert_eq!(attempts(app_dir.path(), "P"), ("verified".into(), 0));
}

/// Takes as long as the retry waits add up to (30 s).
#[tokio::test(flavor = "multi_thread")]
async fn connection_that_keeps_dropping_fails_as_one_attempt() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, puts) = start_server_dropping(server_dir.path(), Arc::new(AtomicU32::new(u32::MAX))).await;
    let (engine, ticket) = one_photo_backup_at(url, app_dir.path()).await;
    let file = write(dev_dir.path(), "IMG_1.JPG", b"123456789");

    let out = engine.execute_upload(ticket, file.to_string_lossy().into()).await.unwrap();
    assert_eq!(out, UploadOutcome::Failed);
    assert_eq!(puts.lock().unwrap().len(), 4, "one try and three retries");
    assert_eq!(attempts(app_dir.path(), "P"), ("failed".into(), 1));
}

/// PikPak keeps a hidden placeholder under the name of an interrupted PUT, and a later PUT to that
/// name lands as `name(1)`. So bytes go to a throwaway name first and are then moved into place.
#[tokio::test(flavor = "multi_thread")]
async fn upload_goes_to_temp_name_then_moves_into_place() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (engine, ticket) = one_photo_backup(server_dir.path(), app_dir.path(), Arc::new(AtomicU32::new(0))).await;
    assert_eq!(ticket.remote_path, "/PikPak Photos/Camera/IMG_1.JPG");
    assert!(ticket.request.url.contains("/PikPak%20Photos/Camera/IMG_1.JPG.upload-"), "{}", ticket.request.url);
    let file = write(dev_dir.path(), "IMG_1.JPG", b"123456789");

    let out = engine.execute_upload(ticket, file.to_string_lossy().into()).await.unwrap();
    assert_eq!(out, UploadOutcome::Verified);
    let cam = server_dir.path().join("PikPak Photos/Camera");
    assert_eq!(names_in(&cam), vec!["IMG_1.JPG"], "no temp file left behind");
    assert_eq!(std::fs::read(cam.join("IMG_1.JPG")).unwrap(), b"123456789");
}

/// The chosen name was free when the ticket was made but is taken by the time the upload ends
/// (on PikPak: a hidden placeholder from an earlier, interrupted upload). The move must not
/// overwrite it; the upload takes the next free name instead and records that path.
#[tokio::test(flavor = "multi_thread")]
async fn upload_takes_next_name_when_final_name_is_taken() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (engine, ticket) = one_photo_backup(server_dir.path(), app_dir.path(), Arc::new(AtomicU32::new(0))).await;
    let cam = server_dir.path().join("PikPak Photos/Camera");
    std::fs::write(cam.join("IMG_1.JPG"), b"someone else").unwrap();
    let file = write(dev_dir.path(), "IMG_1.JPG", b"123456789");

    let out = engine.execute_upload(ticket, file.to_string_lossy().into()).await.unwrap();
    assert_eq!(out, UploadOutcome::Verified);
    assert_eq!(names_in(&cam), vec!["IMG_1 (2).JPG", "IMG_1.JPG"]);
    assert_eq!(std::fs::read(cam.join("IMG_1.JPG")).unwrap(), b"someone else");
    assert_eq!(std::fs::read(cam.join("IMG_1 (2).JPG")).unwrap(), b"123456789");
    let c = rusqlite::Connection::open(app_dir.path().join("index.sqlite")).unwrap();
    let path: String = c.query_row("SELECT remote_path FROM local_assets WHERE local_id='P'", [], |r| r.get(0)).unwrap();
    assert_eq!(path, "/PikPak Photos/Camera/IMG_1 (2).JPG");
}

/// iOS runs the PUT itself from `ticket.request`, then reports back.
#[tokio::test(flavor = "multi_thread")]
async fn external_upload_is_moved_into_place() {
    let (server_dir, app_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (engine, ticket) = one_photo_backup(server_dir.path(), app_dir.path(), Arc::new(AtomicU32::new(0))).await;
    let mut req = plain_http().put(&ticket.request.url).body(b"123456789".to_vec());
    for (k, v) in &ticket.request.headers {
        req = req.header(k, v);
    }
    let status = req.send().await.unwrap().status().as_u16();

    let out = engine.complete_external_upload("P".into(), status, 9).await.unwrap();
    assert_eq!(out, UploadOutcome::Verified);
    let cam = server_dir.path().join("PikPak Photos/Camera");
    assert_eq!(names_in(&cam), vec!["IMG_1.JPG"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_upload_leaves_no_temp_file() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (engine, ticket) = one_photo_backup(server_dir.path(), app_dir.path(), Arc::new(AtomicU32::new(0))).await;
    // The PUT lands, but the platform reports a failure (e.g. the response was lost).
    let mut req = plain_http().put(&ticket.request.url).body(b"123456789".to_vec());
    for (k, v) in &ticket.request.headers {
        req = req.header(k, v);
    }
    req.send().await.unwrap();
    let out = engine.complete_external_upload("P".into(), 500, 0).await.unwrap();
    assert_eq!(out, UploadOutcome::Failed);
    assert!(names_in(&server_dir.path().join("PikPak Photos/Camera")).is_empty());
    let _ = dev_dir;
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_failed_picks_up_files_that_ran_out_of_attempts() {
    let (server_dir, app_dir, dev_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (engine, _) = one_photo_backup(server_dir.path(), app_dir.path(), Arc::new(AtomicU32::new(0))).await;
    for _ in 0..5 {
        engine.mark_upload_failed("P".into(), "cannot open file".into()).unwrap();
    }
    age_failures(app_dir.path());
    assert!(engine.next_upload_batch(10).await.unwrap().is_empty(), "automatic runs give up after 5 attempts");

    assert_eq!(engine.retry_failed().unwrap(), 1);
    let st = engine.status().unwrap();
    assert_eq!(st.failed, 1, "still failed until the retry works");
    assert_eq!(st.failures, vec![UploadFailure { file_name: "IMG_1.JPG".into(), error: "cannot open file".into() }]);
    assert_eq!(engine.next_upload_batch(10).await.unwrap().len(), 1);

    // Failing again inside the same run must not be picked up again straight away.
    engine.mark_upload_failed("P".into(), "cannot open file".into()).unwrap();
    assert!(engine.next_upload_batch(10).await.unwrap().is_empty());

    // Pressed again within the cooldown: retried, and this time it works.
    engine.retry_failed().unwrap();
    let t = engine.next_upload_batch(10).await.unwrap();
    assert_eq!(t.len(), 1);
    let file = write(dev_dir.path(), "IMG_1.JPG", b"123456789");
    assert_eq!(engine.execute_upload(t[0].clone(), file.to_string_lossy().into()).await.unwrap(), UploadOutcome::Verified);
    let st = engine.status().unwrap();
    assert_eq!((st.failed, st.failures.len()), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_that_backup_will_not_retry_are_not_reported() {
    let (server_dir, app_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (engine, _) = one_photo_backup(server_dir.path(), app_dir.path(), Arc::new(AtomicU32::new(0))).await;
    let gen = engine.begin_local_sync().unwrap();
    let video = LocalAssetInput { kind: MediaKind::Video, ..asset("V", "VID_1.MP4", 9, 1_700_000_000) };
    engine.add_local_assets("lib".into(), gen, vec![video]).unwrap();
    engine.mark_upload_failed("P".into(), "x".into()).unwrap();
    engine.mark_upload_failed("V".into(), "x".into()).unwrap();
    assert_eq!(engine.status().unwrap().failed, 2);

    let mut s = engine.settings().unwrap();
    s.backup_videos = false;
    engine.update_settings(s).unwrap();
    assert_eq!(engine.status().unwrap().failed, 1, "video backup is off");

    engine
        .set_backup_folder(BackupFolder { local_folder_id: "lib".into(), local_name: "Camera".into(), remote_name: "Camera".into(), enabled: false })
        .unwrap();
    let st = engine.status().unwrap();
    assert_eq!((st.failed, st.failures.len()), (0, 0), "folder backup is off");
}

#[test]
fn upload_concurrency_is_four() {
    assert_eq!(pikpak_core::upload_concurrency(), 4);
}
