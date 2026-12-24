//! The object native apps talk to.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use sha1::{Digest, Sha1};

use crate::cache;
use crate::dates;
use crate::dav::DavClient;
use crate::db::{self, state, Db, LocalRow, RemoteRow};
use crate::error::{CoreError, Result};
use crate::index::{IndexEntry, IndexFile, VERSION};
use crate::media::{self, Container};
use crate::motion;
use crate::naming;
use crate::types::*;

/// Services only the host OS can provide. Implemented in Swift / Kotlin.
#[uniffi::export(with_foreign)]
pub trait PlatformBridge: Send + Sync {
    /// Write a JPEG thumbnail (longest side `max_pixels`) of a local photo or video file.
    fn render_thumbnail(&self, source_path: String, kind: MediaKind, dest_path: String, max_pixels: u32) -> bool;
    /// Write a JPEG thumbnail of a remote video, streaming it with `request` (HTTP range reads).
    fn render_remote_video_thumbnail(&self, request: HttpRequest, dest_path: String, max_pixels: u32) -> bool;
    fn log(&self, message: String);
}

const THUMB_PX: u32 = 512;
/// Seconds to wait before each new try of an upload whose connection dropped. Android cuts every
/// open connection when the phone moves between mobile data and Wi-Fi.
const NETWORK_RETRY_SECS: [u64; 3] = [2, 8, 20];
const MAX_PHOTO_DOWNLOAD_FOR_THUMB: u64 = 80 * 1024 * 1024;
const HEAD_BYTES: u64 = 256 * 1024;
const VIEW_CACHE_MAX: u64 = 1024 * 1024 * 1024;
const MOTION_CACHE_MAX: u64 = 200 * 1024 * 1024;

/// What one read of a PikPak item's head found.
struct Resolved {
    ts: i64,
    src: DateSource,
    duration_ms: Option<u64>,
    motion_offset: Option<i64>,
}

#[derive(uniffi::Object)]
pub struct Engine {
    db: Mutex<Db>,
    dav: RwLock<Option<DavClient>>,
    platform: Arc<dyn PlatformBridge>,
    data_dir: PathBuf,
    cache_dir: Mutex<PathBuf>,
    device_id: String,
    tz_offset: AtomicI32,
    made_dirs: Mutex<HashSet<String>>,
    thumb_gate: tokio::sync::Semaphore,
}

fn sha1_hex(s: &str) -> String {
    hex::encode(Sha1::digest(s.as_bytes()))
}

/// Sibling temp name for an atomic write to `dest`, unique per call so concurrent writers of the
/// same cache file never share (and truncate) a temp file.
fn tmp_name(dest: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut n = dest.file_name().unwrap_or_default().to_os_string();
    n.push(format!(".{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    dest.with_file_name(n)
}

/// Move a fully written temp file onto `dest`. A lost race (dest already there) counts as success.
async fn publish(tmp: &Path, dest: &Path) -> Result<()> {
    match tokio::fs::rename(tmp, dest).await {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = tokio::fs::remove_file(tmp).await;
            if dest.exists() { Ok(()) } else { Err(e.into()) }
        }
    }
}

/// Lowercase extension of `name`, or `fallback`.
fn ext_of(name: &str, fallback: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, e)) if !e.is_empty() && e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()) => e.to_ascii_lowercase(),
        _ => fallback.to_string(),
    }
}

/// Offset of the video embedded in the file `f` (-1: none), from its head and the 8 bytes at the offset.
fn probe_motion_file(f: &mut std::fs::File, size: u64) -> std::io::Result<i64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut head = vec![];
    f.seek(SeekFrom::Start(0))?;
    f.take(HEAD_BYTES.min(size)).read_to_end(&mut head)?;
    let Some(off) = motion::embedded_video_offset(&head, size) else { return Ok(-1) };
    let mut eight = vec![];
    f.seek(SeekFrom::Start(off))?;
    f.take(8).read_to_end(&mut eight)?;
    Ok(if motion::looks_like_mp4(&eight) { off as i64 } else { -1 })
}

impl Engine {
    fn db(&self) -> std::sync::MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn dav(&self) -> Result<DavClient> {
        self.dav
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(CoreError::NotConfigured { msg: "PikPak account not set".into() })
    }

    fn log(&self, msg: impl Into<String>) {
        self.platform.log(msg.into());
    }

    fn root_path(&self) -> Result<String> {
        let s = self.db().load_settings()?;
        Ok(format!("/{}", naming::validate_segment(&s.root_name, "Backup folder name")?))
    }

    fn cache_dir(&self) -> PathBuf {
        self.cache_dir.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// `<cache_dir>/<sub>/<sha1(key|size)>.<ext>`, creating the directory.
    fn cache_file(&self, sub: &str, key: &str, size: u64, ext: &str) -> Result<PathBuf> {
        let dir = self.cache_dir().join(sub);
        std::fs::create_dir_all(&dir)?;
        Ok(dir.join(format!("{}.{ext}", sha1_hex(&format!("{key}|{size}")))))
    }

    /// Cap `dir` after `written` was added. A failure here never fails the caller.
    fn prune_cache(&self, dir: &Path, max: u64, written: &Path) {
        if let Err(e) = cache::prune_keeping(dir, max, Some(written)) {
            self.log(format!("cache prune {}: {e}", dir.display()));
        }
    }

    /// Store `bytes` at `dest` via a temp name so a half-written file is never taken for a cached one.
    async fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
        let tmp = tmp_name(dest);
        if let Err(e) = tokio::fs::write(&tmp, bytes).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e.into());
        }
        publish(&tmp, dest).await
    }

    /// Download `path` to `dest` (temp name, then rename), cap the cache, return `dest`.
    async fn download_cached(&self, dav: &DavClient, path: &str, dest: &Path, expected: u64, max: u64) -> Result<()> {
        let tmp = tmp_name(dest);
        // `download` stages in `<tmp>.part`; clean both on failure.
        let part = tmp.with_extension("part");
        let got = match dav.download(path, &tmp).await {
            Ok(n) => n,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
        };
        if got != expected {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(CoreError::Io { msg: format!("{path}: got {got} bytes, expected {expected}") });
        }
        publish(&tmp, dest).await?;
        if let Some(dir) = dest.parent() {
            self.prune_cache(dir, max, dest);
        }
        Ok(())
    }

    fn thumb_cache(&self, key: &str) -> PathBuf {
        self.data_dir.join("thumbs").join(format!("{key}.jpg"))
    }

    async fn ensure_dir(&self, dav: &DavClient, dir: &str) -> Result<()> {
        if self.made_dirs.lock().unwrap().contains(dir) {
            return Ok(());
        }
        dav.mkdir_p(dir).await?;
        self.made_dirs.lock().unwrap().insert(dir.to_string());
        Ok(())
    }

    fn put_request(&self, dav: &DavClient, remote_path: &str) -> HttpRequest {
        let mut headers = dav.auth_headers();
        headers.insert("Content-Type".into(), "application/octet-stream".into());
        HttpRequest { method: "PUT".into(), url: dav.url(remote_path), headers }
    }

    /// Confirm the upload landed with the right size; retry a little for eventual consistency.
    async fn verify(&self, local: &LocalRow, remote_path: &str) -> Result<UploadOutcome> {
        let dav = self.dav()?;
        let mut dropped = None;
        for attempt in 0..4 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(800 * attempt)).await;
            }
            let found = match dav.stat(remote_path).await {
                Ok(found) => found,
                Err(e @ CoreError::RateLimited { .. }) => {
                    self.fail_upload(&local.local_id, &e)?;
                    return Ok(UploadOutcome::Failed);
                }
                // An error here would cancel the other uploads of the batch.
                Err(e @ CoreError::Network { .. }) => {
                    dropped = Some(e);
                    continue;
                }
                Err(e) => return Err(e),
            };
            dropped = None;
            if let Some(e) = found {
                if !e.is_dir && e.size == local.size {
                    let db = self.db();
                    db.record_backup(local, remote_path, e.modified_at)?;
                    db.set_local_state(&local.local_id, state::VERIFIED, Some(remote_path), None)?;
                    // A Live Photo's video: record which still it belongs to.
                    if let Some(main_id) = &local.companion_of {
                        if let Some(still) = db.local(main_id)?.and_then(|m| m.remote_path) {
                            db.set_explicit_pair(remote_path, &still)?;
                        }
                    }
                    return Ok(UploadOutcome::Verified);
                }
            }
        }
        if let Some(e) = dropped {
            self.fail_upload(&local.local_id, &e)?;
            return Ok(UploadOutcome::Failed);
        }
        self.db().set_local_state(
            &local.local_id,
            state::FAILED,
            None,
            Some("upload not found on PikPak with the expected size"),
        )?;
        Ok(UploadOutcome::Failed)
    }

    async fn upload_open_file(&self, ticket: UploadTicket, f: tokio::fs::File) -> Result<UploadOutcome> {
        let dav = self.dav()?;
        let local = self
            .db()
            .local(&ticket.local_id)?
            .ok_or(CoreError::NotFound { path: ticket.local_id.clone() })?;
        let actual = f.metadata().await?.len();
        let local = if actual != local.size {
            // Exported bytes are the truth (e.g. iOS reports an estimated size).
            self.db().conn.execute(
                "UPDATE local_assets SET size=?2 WHERE local_id=?1",
                rusqlite::params![local.local_id, actual as i64],
            )?;
            LocalRow { size: actual, ..local }
        } else {
            local
        };
        let put_path = self.db().upload_path(&ticket.local_id)?;
        let mut put_path = put_path.unwrap_or_else(|| ticket.remote_path.clone());
        let mut attempt = 0;
        let mut drops = 0;
        loop {
            use tokio::io::AsyncSeekExt;
            // A sent body is used up: each try reads the file again from the start.
            let mut body = f.try_clone().await?;
            body.seek(std::io::SeekFrom::Start(0)).await?;
            match dav.put_open_file_try(&put_path, body, attempt).await {
                Ok(()) => break,
                Err(CoreError::RateLimited { .. }) if attempt < crate::dav::RATE_LIMIT_RETRIES => attempt += 1,
                Err(e @ CoreError::Network { .. }) if drops < NETWORK_RETRY_SECS.len() => {
                    let wait = NETWORK_RETRY_SECS[drops];
                    drops += 1;
                    self.log(format!("upload {}: {e}; trying again in {wait} s", ticket.remote_path));
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    self.discard_upload(&dav, &ticket.local_id, &put_path, &ticket.remote_path).await;
                    // PikPak still holds the interrupted name, so this try needs a new one.
                    put_path = naming::upload_temp_path(&ticket.remote_path, &upload_token(&ticket.local_id));
                    self.db().set_upload_path(&ticket.local_id, Some(&put_path))?;
                }
                Err(e) => {
                    self.discard_upload(&dav, &ticket.local_id, &put_path, &ticket.remote_path).await;
                    self.fail_upload(&ticket.local_id, &e)?;
                    self.log(format!("upload {} failed: {e}", ticket.remote_path));
                    return Ok(UploadOutcome::Failed);
                }
            }
        }
        self.finish_upload(&local, &put_path, &ticket.remote_path).await
    }

    /// Move the uploaded bytes from `put_path` to their final name, then verify. The name picked
    /// for the ticket can be taken by now (on PikPak, by the hidden placeholder an interrupted
    /// upload leaves behind): then the next free name is used and recorded.
    async fn finish_upload(&self, local: &LocalRow, put_path: &str, remote_path: &str) -> Result<UploadOutcome> {
        if put_path == remote_path {
            // Ticket from before uploads went through a temporary name.
            return self.verify(local, remote_path).await;
        }
        let dav = self.dav()?;
        match self.move_into_place(&dav, local, put_path, remote_path).await {
            Ok(final_path) => self.verify(local, &final_path).await,
            Err(e) => {
                self.log(format!("upload {remote_path}: could not move into place: {e}"));
                self.discard_upload(&dav, &local.local_id, put_path, remote_path).await;
                self.fail_upload(&local.local_id, &e)?;
                Ok(UploadOutcome::Failed)
            }
        }
    }

    async fn move_into_place(&self, dav: &DavClient, local: &LocalRow, put_path: &str, remote_path: &str) -> Result<String> {
        const NAME_TRIES: u32 = 20;
        let dir = naming::parent(remote_path);
        let wanted = naming::file_name(remote_path).to_string();
        let base = companion_name(&self.db(), local)?.unwrap_or_else(|| local.name.clone());
        let mut last = None;
        for n in 1..=NAME_TRIES {
            let candidate = if n == 1 {
                remote_path.to_string()
            } else {
                let name = naming::with_suffix(&base, n);
                if name == wanted {
                    continue;
                }
                let c = naming::join(&dir, &name);
                let reserved = self.db().path_reserved(&c, &local.local_id)?;
                if reserved || dav.stat(&c).await?.is_some() {
                    continue;
                }
                c
            };
            match dav.move_to(put_path, &candidate).await {
                Ok(()) => {
                    let db = self.db();
                    if candidate != remote_path {
                        self.log(format!("upload {remote_path}: name taken on PikPak, stored as {candidate}"));
                        db.set_local_state(&local.local_id, state::UPLOADING, Some(&candidate), None)?;
                    }
                    db.set_upload_path(&local.local_id, None)?;
                    return Ok(candidate);
                }
                // A taken destination: PikPak says 500, other servers 412.
                Err(e @ CoreError::Http { .. }) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or(CoreError::Invalid { msg: format!("no free name for {remote_path}") }))
    }

    /// Best effort: remove an upload's temporary file. A unique name per try means this can only
    /// ever hit this try's own bytes.
    async fn discard_upload(&self, dav: &DavClient, local_id: &str, put_path: &str, remote_path: &str) {
        if put_path != remote_path {
            if let Err(e) = dav.delete(put_path).await {
                self.log(format!("delete {put_path}: {e}"));
            }
        }
        let _ = self.db().set_upload_path(local_id, None);
    }

    /// Record a failed upload. A rate limit does not count as one of the file's attempts.
    fn fail_upload(&self, local_id: &str, e: &CoreError) -> Result<()> {
        match e {
            CoreError::RateLimited { .. } => self.db().set_rate_limited(local_id, &e.to_string()),
            _ => self.db().set_local_state(local_id, state::FAILED, None, Some(&e.to_string())),
        }
    }

    /// Offset of a Motion Photo's embedded video, from a photo's `head`: -1 when checked and
    /// none, `None` when the confirming read failed (not a check).
    async fn probe_motion(&self, dav: &DavClient, row: &RemoteRow, head: &[u8]) -> Option<i64> {
        let Some(off) = motion::embedded_video_offset(head, row.size) else { return Some(-1) };
        match dav.get_range(&row.path, off, 8).await {
            Ok(b) if motion::looks_like_mp4(&b) => Some(off as i64),
            Ok(_) => Some(-1),
            Err(e) => {
                self.log(format!("motion {}: {e}", row.path));
                None
            }
        }
    }

    /// `None` when a read failed: the modified time is only a last resort for files that were
    /// read and carry no date, never a stand-in for a network or server error.
    async fn resolve_date(&self, dav: &DavClient, row: &RemoteRow) -> Option<Resolved> {
        let tz = self.tz_offset.load(Ordering::Relaxed);
        let date = |ts, src| Some(Resolved { ts, src, duration_ms: None, motion_offset: None });
        if let Some(sc) = &row.sidecar {
            match dav.get_bytes(sc).await {
                Ok(bytes) => {
                    if let Some(ts) = dates::from_takeout_json(&bytes) {
                        return date(ts, DateSource::TakeoutSidecar);
                    }
                }
                Err(CoreError::NotFound { .. }) => {}
                Err(e) => {
                    self.log(format!("date {}: sidecar: {e}", row.path));
                    return None;
                }
            }
        }
        if let Some(ts) = dates::from_file_name(&row.name, tz) {
            return date(ts, DateSource::FileName);
        }
        let head = match dav.get_range(&row.path, 0, HEAD_BYTES.min(row.size.max(1))).await {
            Ok(h) => h,
            Err(e) => {
                self.log(format!("date {}: {e}", row.path));
                return None;
            }
        };
        let motion_offset = match row.kind {
            MediaKind::Photo => self.probe_motion(dav, row, &head).await,
            MediaKind::Video => None,
        };
        let mut duration_ms = None;
        let mut found = None;
        match media::sniff(&head) {
            Container::IsoBmff => {
                let r = dates::mp4_header(row.size, |off, n| {
                    let dav = dav.clone();
                    let p = row.path.clone();
                    async move { dav.get_range(&p, off, n).await }
                })
                .await;
                match r {
                    Ok(Some(m)) => {
                        duration_ms = m.duration_ms;
                        found = m.created.map(|ts| (ts, DateSource::VideoHeader));
                    }
                    Ok(None) => {}
                    Err(e) => {
                        self.log(format!("date {}: {e}", row.path));
                        return None;
                    }
                }
            }
            Container::Other => {}
            _ => found = dates::from_exif(&head, tz).map(|ts| (ts, DateSource::Exif)),
        }
        let (ts, src) = found.unwrap_or((row.mtime.unwrap_or(0), DateSource::ModifiedTime));
        Some(Resolved { ts, src, duration_ms, motion_offset })
    }

    async fn scan_tree(&self, dav: &DavClient, root: &str, gen: i64, meta: &str, report: &mut ScanReport) -> Result<()> {
        let mut queue = VecDeque::from([naming::normalize(root)]);
        while let Some(dir) = queue.pop_front() {
            report.folders += 1;
            let entries = match dav.list(&dir).await {
                Ok(v) => v,
                Err(CoreError::NotFound { .. }) => continue,
                Err(e) => return Err(e),
            };
            let mut jsons: HashMap<String, String> = HashMap::new();
            let mut media_in_dir: Vec<String> = vec![];
            for e in &entries {
                let name = naming::file_name(&e.path).to_string();
                if e.is_dir {
                    if !naming::is_within(&e.path, meta) {
                        queue.push_back(e.path.clone());
                    }
                    continue;
                }
                if name.to_ascii_lowercase().ends_with(".json") {
                    if let Some(m) = dates::takeout_media_name(&name) {
                        jsons.insert(m, e.path.clone());
                    }
                    continue;
                }
                let Some(kind) = media::kind_from_name(&name) else { continue };
                self.db().upsert_remote(&e.path, &name, e.size, e.modified_at, e.etag.as_deref(), kind, "scan", gen)?;
                media_in_dir.push(name);
                report.media_files += 1;
            }
            if !jsons.is_empty() {
                let db = self.db();
                for name in media_in_dir {
                    let hit = jsons.get(&name).or_else(|| {
                        // Takeout truncates long names (sidecar name is a prefix of the media name).
                        jsons.iter().find(|(k, _)| k.len() >= 30 && name.starts_with(k.as_str())).map(|(_, v)| v)
                    });
                    if let Some(json) = hit {
                        db.set_sidecar(&naming::join(&dir, &name), json)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Engine {
    /// `data_dir`: app-private writable directory. `device_id`: stable per install.
    /// `tz_offset_secs`: current UTC offset, used to interpret naive timestamps.
    #[uniffi::constructor]
    pub fn new(
        data_dir: String,
        device_id: String,
        tz_offset_secs: i32,
        platform: Arc<dyn PlatformBridge>,
    ) -> Result<Arc<Self>> {
        let dir = PathBuf::from(&data_dir);
        std::fs::create_dir_all(dir.join("thumbs"))?;
        std::fs::create_dir_all(dir.join("tmp"))?;
        let db = Db::open(dir.join("index.sqlite").to_str().unwrap_or("index.sqlite"))?;
        let id = naming::validate_segment(&device_id, "device id")?;
        Ok(Arc::new(Engine {
            db: Mutex::new(db),
            dav: RwLock::new(None),
            platform,
            cache_dir: Mutex::new(dir.join("cache")),
            data_dir: dir,
            device_id: id,
            tz_offset: AtomicI32::new(tz_offset_secs),
            made_dirs: Mutex::new(HashSet::new()),
            thumb_gate: tokio::sync::Semaphore::new(4),
        }))
    }

    /// Where viewer caches live. Platforms pass their OS cache directory.
    pub fn set_cache_dir(&self, path: String) -> Result<()> {
        let p = PathBuf::from(path);
        std::fs::create_dir_all(&p)?;
        *self.cache_dir.lock().unwrap_or_else(|e| e.into_inner()) = p;
        Ok(())
    }

    pub fn set_timezone_offset(&self, tz_offset_secs: i32) {
        self.tz_offset.store(tz_offset_secs, Ordering::Relaxed);
    }

    // ---------- account ----------

    /// Credentials live in Keychain/Keystore on the platform side and are handed in at startup.
    pub fn configure_account(&self, account: AccountConfig) -> Result<()> {
        let c = DavClient::new(&account.server_url, &account.username, &account.password)?;
        *self.dav.write().unwrap() = Some(c);
        self.made_dirs.lock().unwrap().clear();
        Ok(())
    }

    pub fn sign_out(&self) {
        *self.dav.write().unwrap() = None;
    }

    pub fn is_configured(&self) -> bool {
        self.dav.read().unwrap().is_some()
    }

    pub async fn test_connection(&self) -> Result<()> {
        self.dav()?.propfind("/", 0).await.map(|_| ())
    }

    // ---------- settings & folders ----------

    pub fn settings(&self) -> Result<Settings> {
        self.db().load_settings()
    }

    pub fn update_settings(&self, settings: Settings) -> Result<()> {
        let mut s = settings;
        s.root_name = naming::validate_segment(&s.root_name, "Backup folder name")?;
        if s.schedule_time_minutes >= 24 * 60 {
            return Err(CoreError::Invalid { msg: "Backup time must be within the day".into() });
        }
        self.db().save_settings(&s)?;
        self.made_dirs.lock().unwrap().clear();
        Ok(())
    }

    pub fn backup_folders(&self) -> Result<Vec<BackupFolder>> {
        self.db().list_folders()
    }

    pub fn set_backup_folder(&self, folder: BackupFolder) -> Result<()> {
        let mut f = folder;
        f.remote_name = naming::validate_segment(&f.remote_name, "PikPak folder name")?;
        self.db().upsert_folder(&f)
    }

    pub fn remove_backup_folder(&self, local_folder_id: String) -> Result<()> {
        self.db().remove_folder(&local_folder_id)
    }

    // ---------- device inventory ----------

    /// Start a full device enumeration. Pass the returned generation to the calls below.
    pub fn begin_local_sync(&self) -> Result<i64> {
        self.db().next_local_gen()
    }

    pub fn add_local_assets(&self, folder_id: String, generation: i64, assets: Vec<LocalAssetInput>) -> Result<()> {
        // A platform with no capture date reports the modified time as taken_at (Android
        // MediaStore without DATE_TAKEN). A date in the file name is closer to the real one.
        let tz = self.tz_offset.load(Ordering::Relaxed);
        let assets: Vec<LocalAssetInput> = assets
            .into_iter()
            .map(|mut a| {
                if a.taken_at <= 0 || a.taken_at == a.modified_at {
                    if let Some(ts) = dates::from_file_name(&a.file_name, tz) {
                        a.taken_at = ts;
                    }
                }
                a
            })
            .collect();
        self.db().upsert_local_assets(&folder_id, generation, &assets)
    }

    /// Everything in `folder_id` not reported in this generation has left the device.
    pub fn finish_local_sync(&self, folder_id: String, generation: i64) -> Result<u64> {
        let mut db = self.db();
        let n = db.finish_local_gen(&folder_id, generation)?;
        db.match_local_to_remote()?;
        Ok(n)
    }

    pub fn status(&self) -> Result<BackupStatus> {
        self.db().status()
    }

    // ---------- scheduling ----------

    pub fn should_run_backup(&self, conditions: DeviceConditions, manual: bool) -> Result<bool> {
        if !self.is_configured() {
            return Ok(false);
        }
        let s = self.db().load_settings()?;
        if manual {
            return Ok(true);
        }
        if !s.schedule_enabled {
            return Ok(false);
        }
        if s.wifi_only && !conditions.on_wifi {
            return Ok(false);
        }
        if s.charging_only && !conditions.charging {
            return Ok(false);
        }
        if !conditions.charging
            && (conditions.low_power_mode || conditions.battery_percent < s.min_battery_percent)
        {
            return Ok(false);
        }
        Ok(true)
    }

    // ---------- upload ----------

    /// Reserve up to `limit` pending assets, create their PikPak folders, and return tickets.
    /// Assets already present on PikPak (same path and size) are marked backed up and skipped.
    pub async fn next_upload_batch(&self, limit: u32) -> Result<Vec<UploadTicket>> {
        let dav = self.dav()?;
        let root = self.root_path()?;
        let (rows, folders) = {
            let db = self.db();
            let s = db.load_settings()?;
            let folders: HashMap<String, BackupFolder> =
                db.list_folders()?.into_iter().map(|f| (f.local_folder_id.clone(), f)).collect();
            (db.pending_uploads(limit, s.backup_videos)?, folders)
        };
        let mut out = vec![];
        for row in rows {
            let Some(folder) = folders.get(&row.folder_id) else { continue };
            let dir = naming::join(&root, &folder.remote_name);
            if let Err(e) = self.ensure_dir(&dav, &dir).await {
                self.log(format!("mkdir {dir}: {e}"));
                // Rows already reserved still go up; the rest wait for the next batch.
                return if out.is_empty() { Err(e) } else { Ok(out) };
            }
            // A Live Photo's video takes the photo's PikPak name (IMG_1 (2).HEIC + IMG_1 (2).MOV).
            let base_name = companion_name(&self.db(), &row)?.unwrap_or_else(|| row.name.clone());
            let mut n = 1u32;
            let target = loop {
                let name = if n == 1 { base_name.clone() } else { naming::with_suffix(&base_name, n) };
                let candidate = naming::join(&dir, &name);
                n += 1;
                if self.db().path_reserved(&candidate, &row.local_id)? {
                    continue;
                }
                let found = match dav.stat(&candidate).await {
                    Ok(found) => found,
                    Err(e) if !out.is_empty() => {
                        self.log(format!("stat {candidate}: {e}"));
                        return Ok(out);
                    }
                    Err(e) => return Err(e),
                };
                match found {
                    None => break Some(candidate),
                    Some(e) if !e.is_dir && e.size == row.size => {
                        // Already there (reinstall, or an earlier run lost its state).
                        let db = self.db();
                        db.record_backup(&row, &candidate, e.modified_at)?;
                        db.set_local_state(&row.local_id, state::VERIFIED, Some(&candidate), None)?;
                        break None;
                    }
                    Some(_) => continue,
                }
            };
            let Some(remote_path) = target else { continue };
            // A try that never finished (app killed after the PUT) may have left its file.
            let stale = self.db().upload_path(&row.local_id)?;
            if let Some(stale) = stale {
                if let Err(e) = dav.delete(&stale).await {
                    self.log(format!("delete {stale}: {e}"));
                }
            }
            let put_path = naming::upload_temp_path(&remote_path, &upload_token(&row.local_id));
            {
                let db = self.db();
                db.set_local_state(&row.local_id, state::UPLOADING, Some(&remote_path), None)?;
                db.set_upload_path(&row.local_id, Some(&put_path))?;
            }
            out.push(UploadTicket {
                local_id: row.local_id.clone(),
                file_name: row.name.clone(),
                request: self.put_request(&dav, &put_path),
                remote_path,
                size: row.size,
                kind: row.kind,
            });
        }
        Ok(out)
    }

    /// Upload `file_path` (exported by the platform) for `ticket`, then verify.
    pub async fn execute_upload(&self, ticket: UploadTicket, file_path: String) -> Result<UploadOutcome> {
        let f = match tokio::fs::File::open(&file_path).await {
            Ok(f) => f,
            Err(e) => {
                self.db().set_local_state(&ticket.local_id, state::FAILED, None, Some(&e.to_string()))?;
                return Ok(UploadOutcome::Failed);
            }
        };
        self.upload_open_file(ticket, f).await
    }

    /// Upload from an open file descriptor (Android `ParcelFileDescriptor`). The fd is duplicated;
    /// the caller keeps ownership and closes its own copy.
    #[cfg(unix)]
    pub async fn execute_upload_fd(&self, ticket: UploadTicket, fd: i32) -> Result<UploadOutcome> {
        use std::os::fd::BorrowedFd;
        if fd < 0 {
            return Err(CoreError::Invalid { msg: "bad file descriptor".into() });
        }
        // SAFETY: the caller guarantees `fd` is open for the duration of this call; we dup it.
        let owned = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
        let f = std::fs::File::from(owned);
        use std::io::Seek;
        let mut f = f;
        f.seek(std::io::SeekFrom::Start(0))?;
        self.upload_open_file(ticket, tokio::fs::File::from_std(f)).await
    }

    /// For uploads the platform ran itself (iOS background URLSession).
    pub async fn complete_external_upload(&self, local_id: String, http_status: u16, uploaded_size: u64) -> Result<UploadOutcome> {
        let Some(mut local) = self.db().local(&local_id)? else {
            return Err(CoreError::NotFound { path: local_id });
        };
        let Some(remote_path) = local.remote_path.clone() else {
            return Err(CoreError::Invalid { msg: "no upload in progress".into() });
        };
        let put_path = self.db().upload_path(&local_id)?;
        let put_path = put_path.unwrap_or_else(|| remote_path.clone());
        if !(200..300).contains(&http_status) {
            // The bytes may have landed even though the platform saw a failure.
            if let Ok(dav) = self.dav() {
                self.discard_upload(&dav, &local_id, &put_path, &remote_path).await;
            }
            let msg = format!("HTTP {http_status}");
            if matches!(http_status, 429 | 503) {
                self.db().set_rate_limited(&local_id, &msg)?;
            } else {
                self.db().set_local_state(&local_id, state::FAILED, None, Some(&msg))?;
            }
            return Ok(UploadOutcome::Failed);
        }
        if uploaded_size > 0 && uploaded_size != local.size {
            self.db().conn.execute(
                "UPDATE local_assets SET size=?2 WHERE local_id=?1",
                rusqlite::params![local_id, uploaded_size as i64],
            )?;
            local.size = uploaded_size;
        }
        self.finish_upload(&local, &put_path, &remote_path).await
    }

    pub fn mark_upload_failed(&self, local_id: String, message: String) -> Result<()> {
        self.db().set_local_state(&local_id, state::FAILED, None, Some(&message))
    }

    /// Call once at the start of a backup the user asked for, so failed files are tried again now
    /// even if they are cooling down or out of attempts. Not for automatic runs.
    pub fn retry_failed(&self) -> Result<u64> {
        self.db().retry_failed()
    }

    /// Call at app start when the platform knows no transfer is still running.
    pub fn reset_stale_uploads(&self) -> Result<u64> {
        self.db().reset_stale_uploads()
    }

    // ---------- free up space / delete ----------

    /// Device items confirmed on PikPak *right now* with matching size. Safe to delete from the device.
    pub async fn cleanup_plan(&self) -> Result<CleanupPlan> {
        let candidates = self.db().cleanup_candidates()?;
        let ok = self.verify_for_delete(candidates.local_ids).await?;
        let mut total = 0;
        {
            let db = self.db();
            for id in &ok {
                if let Some(l) = db.local(id)? {
                    total += l.size;
                }
                // Freeing a Live Photo also frees its video.
                total += db.companions(id)?.iter().filter(|c| c.state != state::DELETED_LOCAL).map(|c| c.size).sum::<u64>();
            }
        }
        Ok(CleanupPlan { local_ids: ok, total_bytes: total })
    }

    /// Re-check on PikPak (one listing per folder) that each item's copy still exists with the same
    /// size. Returns only those ids; the rest go back to "not backed up". Call right before any
    /// delete from the device.
    pub async fn verify_for_delete(&self, local_ids: Vec<String>) -> Result<Vec<String>> {
        let dav = self.dav()?;
        let mut by_dir: HashMap<String, Vec<LocalRow>> = HashMap::new();
        // Deleting a device asset also deletes its companions (a Live Photo's video), so every
        // companion must be safely in PikPak too.
        let mut needs: HashMap<String, Vec<String>> = HashMap::new();
        {
            let db = self.db();
            for id in &local_ids {
                let Some(main) = db.local(id)? else { continue };
                let companions = db.companions(id)?;
                let mut all_ids = vec![];
                let mut eligible = true;
                // A companion no longer on the device (Live turned off, edited) can't be deleted with
                // the photo, so it doesn't need to be in PikPak.
                let companions = companions.into_iter().filter(|c| c.state != state::DELETED_LOCAL);
                for l in std::iter::once(main).chain(companions) {
                    all_ids.push(l.local_id.clone());
                    if (l.state == state::VERIFIED || l.state == state::MATCHED) && l.remote_path.is_some() {
                        let dir = naming::parent(l.remote_path.as_deref().unwrap());
                        by_dir.entry(dir).or_default().push(l);
                    } else {
                        eligible = false;
                    }
                }
                if eligible {
                    needs.insert(id.clone(), all_ids);
                }
            }
        }
        let mut ok = vec![];
        let mut gone = vec![];
        for (dir, rows) in by_dir {
            let listing: HashMap<String, u64> = match dav.list(&dir).await {
                Ok(v) => v.into_iter().filter(|e| !e.is_dir).map(|e| (e.path, e.size)).collect(),
                Err(CoreError::NotFound { .. }) => HashMap::new(),
                Err(e) => return Err(e),
            };
            for l in rows {
                let rp = l.remote_path.clone().unwrap();
                if listing.get(&rp) == Some(&l.size) {
                    ok.push(l.local_id);
                } else {
                    gone.push((l.local_id, rp));
                }
            }
        }
        if !gone.is_empty() {
            let mut db = self.db();
            db.revert_missing(&gone)?;
            self.log(format!("{} backed-up items no longer in PikPak; will upload again", gone.len()));
        }
        // Keep caller's order; an asset passes only if it and all its companions passed.
        let set: HashSet<&String> = ok.iter().collect();
        Ok(local_ids
            .iter()
            .filter(|i| needs.get(*i).is_some_and(|all| all.iter().all(|x| set.contains(x))))
            .cloned()
            .collect())
    }

    /// The platform deleted these from the device (after the system confirmation).
    pub fn confirm_deleted_locally(&self, local_ids: Vec<String>) -> Result<u64> {
        self.db().mark_deleted_locally(&local_ids)
    }

    /// Permanently remove items from PikPak (explicit user action).
    pub async fn delete_remote(&self, paths: Vec<String>) -> Result<()> {
        let dav = self.dav()?;
        // Validate everything before deleting anything.
        let mut targets: Vec<String> = vec![];
        {
            let db = self.db();
            for p in paths {
                let p = naming::normalize(&p);
                if p == "/" || db.remote(&p)?.is_none() {
                    return Err(CoreError::Invalid { msg: format!("refusing to delete {p}: not a known media file") });
                }
                // A Live Photo's video goes with its photo; skip it if it is already gone from PikPak.
                let companions = db.paired_videos(&p)?;
                targets.push(p);
                for c in companions {
                    if db.remote(&c)?.is_some() {
                        targets.push(c);
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        targets.retain(|p| seen.insert(p.clone()));
        let mut done = vec![];
        let mut failure = None;
        for p in targets {
            match dav.delete(&p).await {
                Ok(()) => done.push(p),
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        // Record what was deleted even if a later delete failed.
        self.db().forget_remote(&done)?;
        match failure {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    // ---------- PikPak library (timeline sources) ----------

    pub fn scan_roots(&self) -> Result<Vec<ScanRoot>> {
        self.db().scan_roots()
    }

    pub fn add_scan_root(&self, path: String) -> Result<()> {
        let p = naming::normalize(&path);
        if p == "/" {
            return Err(CoreError::Invalid { msg: "pick a folder, not the PikPak root".into() });
        }
        self.db().set_scan_root(&p, true)
    }

    pub fn remove_scan_root(&self, path: String) -> Result<()> {
        let p = naming::normalize(&path);
        let root = self.root_path()?;
        let mut db = self.db();
        db.remove_scan_root(&p)?;
        // Still covered by the backup folder or another enabled root: keep its items.
        let covered = naming::is_within(&p, &root)
            || db.scan_roots()?.iter().any(|r| r.enabled && naming::is_within(&p, &r.path));
        if !covered {
            let g = db.next_scan_gen()?;
            db.sweep_remote(&p, g)?;
        }
        Ok(())
    }

    /// Folder browser for picking scan roots.
    pub async fn list_remote_dir(&self, path: String) -> Result<Vec<RemoteEntry>> {
        let mut v: Vec<RemoteEntry> = self
            .dav()?
            .list(&path)
            .await?
            .into_iter()
            .filter(|e| !naming::file_name(&e.path).starts_with(".pikpak-photos"))
            .map(|e| RemoteEntry {
                name: naming::file_name(&e.path).to_string(),
                path: e.path,
                is_dir: e.is_dir,
                size: e.size,
                modified_at: e.modified_at,
            })
            .collect();
        v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(v)
    }

    /// Crawl the backup root and every enabled scan root. Cheap: listing only, no downloads.
    pub async fn scan_remote(&self) -> Result<ScanReport> {
        let dav = self.dav()?;
        let root = self.root_path()?;
        let meta = naming::meta_dir(&root);
        let mut roots: Vec<String> = vec![root.clone()];
        for r in self.db().scan_roots()? {
            if r.enabled && !roots.iter().any(|x| naming::is_within(&r.path, x)) {
                roots.push(r.path);
            }
        }
        let gen = self.db().next_scan_gen()?;
        let mut report = ScanReport { folders: 0, media_files: 0, removed: 0, matched_local: 0 };
        for r in &roots {
            match dav.stat(r).await? {
                Some(e) if e.is_dir => {}
                _ => continue, // missing root: leave existing rows alone
            }
            self.scan_tree(&dav, r, gen, &meta, &mut report).await?;
            let mut db = self.db();
            report.removed += db.sweep_remote(r, gen)?;
            db.touch_scan_root(r)?;
        }
        report.matched_local = self.db().match_local_to_remote()?;
        self.db().pair_remote(None)?;
        Ok(report)
    }

    /// Resolve capture dates for up to `limit` PikPak items, re-pairing just their groups, and
    /// probe up to `limit` photos named like Motion Photos. Returns how many dates were resolved.
    pub async fn enrich_dates(&self, limit: u32) -> Result<u32> {
        let dav = self.dav()?;
        let rows = self.db().needs_date(limit)?;
        let results: Vec<(String, Option<Resolved>)> = stream::iter(rows)
            .map(|row| {
                let dav = dav.clone();
                async move {
                    let r = self.resolve_date(&dav, &row).await;
                    (row.path, r)
                }
            })
            .buffer_unordered(6)
            .collect()
            .await;
        let mut resolved_paths = vec![];
        {
            let mut db = self.db();
            for (p, r) in &results {
                match r {
                    Some(r) => {
                        db.set_remote_date(p, r.ts, r.src)?;
                        db.set_remote_media_info(p, r.duration_ms, r.motion_offset)?;
                        resolved_paths.push(p.clone());
                    }
                    None => db.date_read_failed(p)?,
                }
            }
            if !resolved_paths.is_empty() {
                db.pair_remote(Some(&resolved_paths))?;
            }
        }

        let probes = self.db().needs_motion_probe(limit)?;
        let found: Vec<(String, Option<i64>)> = stream::iter(probes)
            .map(|row| {
                let dav = dav.clone();
                async move {
                    let off = match dav.get_range(&row.path, 0, HEAD_BYTES.min(row.size.max(1))).await {
                        Ok(head) => self.probe_motion(&dav, &row, &head).await,
                        Err(e) => {
                            self.log(format!("motion {}: {e}", row.path));
                            None
                        }
                    };
                    (row.path, off)
                }
            })
            .buffer_unordered(6)
            .collect()
            .await;
        let db = self.db();
        for (p, off) in found {
            if off.is_some() {
                db.set_remote_media_info(&p, None, off)?;
            }
        }
        Ok(resolved_paths.len() as u32)
    }

    /// Local JPEG path of a PikPak item's thumbnail, generating and caching it if needed.
    pub async fn remote_thumbnail(&self, path: String) -> Result<Option<String>> {
        let row = match self.db().remote(&path)? {
            Some(r) => r,
            None => return Ok(None),
        };
        let key = sha1_hex(&format!("{}|{}", row.path, row.size));
        let cache = self.thumb_cache(&key);
        if cache.exists() {
            return Ok(Some(cache.to_string_lossy().into()));
        }
        let _permit = self.thumb_gate.acquire().await.map_err(|e| CoreError::Io { msg: e.to_string() })?;
        if cache.exists() {
            return Ok(Some(cache.to_string_lossy().into()));
        }
        let dav = self.dav()?;
        let root = self.root_path()?;
        let thumbs_dir = naming::join(&naming::meta_dir(&root), "thumbs");
        let remote_thumb = naming::join(&thumbs_dir, &format!("{key}.jpg"));

        if row.thumb_key.as_deref() == Some(key.as_str()) {
            if let Ok(bytes) = dav.get_bytes(&remote_thumb).await {
                if !bytes.is_empty() {
                    tokio::fs::write(&cache, bytes).await?;
                    return Ok(Some(cache.to_string_lossy().into()));
                }
            }
        }

        let dest = cache.to_string_lossy().to_string();
        let ok = match row.kind {
            MediaKind::Photo => {
                if row.size > MAX_PHOTO_DOWNLOAD_FOR_THUMB {
                    false
                } else {
                    let src = self.data_dir.join("tmp").join(format!("{key}.src"));
                    dav.download(&row.path, &src).await?;
                    let platform = self.platform.clone();
                    let (s, d) = (src.to_string_lossy().to_string(), dest.clone());
                    let ok = tokio::task::spawn_blocking(move || {
                        platform.render_thumbnail(s, MediaKind::Photo, d, THUMB_PX)
                    })
                    .await
                    .unwrap_or(false);
                    let _ = tokio::fs::remove_file(&src).await;
                    ok
                }
            }
            MediaKind::Video => {
                let mut headers = dav.auth_headers();
                headers.insert("Accept".into(), "*/*".into());
                let req = HttpRequest { method: "GET".into(), url: dav.url(&row.path), headers };
                let platform = self.platform.clone();
                let d = dest.clone();
                tokio::task::spawn_blocking(move || platform.render_remote_video_thumbnail(req, d, THUMB_PX))
                    .await
                    .unwrap_or(false)
            }
        };
        if !ok || !cache.exists() {
            return Ok(None);
        }
        // Share it so other installs skip the download.
        let bytes = tokio::fs::read(&cache).await?;
        if self.ensure_dir(&dav, &thumbs_dir).await.is_ok() && dav.put_bytes(&remote_thumb, bytes).await.is_ok() {
            self.db().set_remote_thumb(&row.path, &key)?;
        }
        Ok(Some(dest))
    }

    /// Authenticated request for viewing/streaming a PikPak item in a native player.
    pub fn remote_request(&self, path: String) -> Result<HttpRequest> {
        let dav = self.dav()?;
        Ok(HttpRequest { method: "GET".into(), url: dav.url(&path), headers: dav.auth_headers() })
    }

    /// Local path of a PikPak item's original, downloading it into the view cache if needed.
    /// A photo not yet checked for an embedded video is probed from the downloaded file.
    pub async fn remote_original(&self, path: String) -> Result<String> {
        let row = self.db().remote(&path)?.ok_or(CoreError::NotFound { path: path.clone() })?;
        let dest = self.cache_file("view", &row.path, row.size, &ext_of(&row.name, "bin"))?;
        if !dest.exists() {
            let dav = self.dav()?;
            self.download_cached(&dav, &row.path, &dest, row.size, VIEW_CACHE_MAX).await?;
        }
        if row.kind == MediaKind::Photo && row.motion_offset.is_none() {
            let (p, size) = (dest.clone(), row.size);
            let off = tokio::task::spawn_blocking(move || std::fs::File::open(p).and_then(|mut f| probe_motion_file(&mut f, size)))
                .await
                .map_err(|e| CoreError::Io { msg: e.to_string() })?;
            match off {
                Ok(off) => self.db().set_remote_media_info(&row.path, None, Some(off))?,
                Err(e) => self.log(format!("motion {}: {e}", row.path)),
            }
        }
        Ok(dest.to_string_lossy().into())
    }

    /// Local `.mp4`/`.mov` of a PikPak still's Live/Motion video: a paired video file, or the video
    /// embedded in the photo. `None` when the item has no motion.
    pub async fn motion_video(&self, path: String) -> Result<Option<String>> {
        let Some(row) = self.db().remote(&path)? else { return Ok(None) };
        if row.kind != MediaKind::Photo {
            return Ok(None);
        }
        let dav = self.dav()?;
        let motion_dir = self.cache_dir().join("motion");

        let paired = self.db().paired_videos(&row.path)?;
        if let Some(vpath) = paired.first() {
            let known = self.db().remote(vpath)?;
            let vsize = match known {
                Some(v) => v.size,
                None => dav.stat(vpath).await?.ok_or(CoreError::NotFound { path: vpath.clone() })?.size,
            };
            let dest = self.cache_file("motion", vpath, vsize, &ext_of(naming::file_name(vpath), "mp4"))?;
            if !dest.exists() {
                self.download_cached(&dav, vpath, &dest, vsize, MOTION_CACHE_MAX).await?;
            }
            return Ok(Some(dest.to_string_lossy().into()));
        }

        let offset = match row.motion_offset {
            Some(o) => o,
            None => {
                let head = dav.get_range(&row.path, 0, HEAD_BYTES.min(row.size.max(1))).await?;
                let Some(o) = self.probe_motion(&dav, &row, &head).await else { return Ok(None) };
                self.db().set_remote_media_info(&row.path, None, Some(o))?;
                o
            }
        };
        if offset < 0 {
            return Ok(None);
        }
        let dest = self.cache_file("motion", &row.path, row.size, "mp4")?;
        if !dest.exists() {
            let offset = offset as u64;
            let original = self.cache_file("view", &row.path, row.size, &ext_of(&row.name, "bin"))?;
            let cached = if original.exists() { slice_file(&original, offset).ok() } else { None };
            let bytes = match cached {
                Some(b) if !b.is_empty() => b,
                _ => dav.get_range(&row.path, offset, row.size.saturating_sub(offset)).await?,
            };
            if bytes.len() as u64 != row.size.saturating_sub(offset) || !motion::looks_like_mp4(&bytes) {
                return Ok(None);
            }
            Self::write_atomic(&dest, &bytes).await?;
            self.prune_cache(&motion_dir, MOTION_CACHE_MAX, &dest);
        }
        Ok(Some(dest.to_string_lossy().into()))
    }

    /// The video embedded in a device photo (Android), read from an open file descriptor that the
    /// caller keeps ownership of. Stores whether the photo has one.
    #[cfg(unix)]
    pub async fn motion_video_fd(&self, local_id: String, fd: i32) -> Result<Option<String>> {
        use std::io::{Read, Seek, SeekFrom};
        use std::os::fd::BorrowedFd;
        if fd < 0 {
            return Err(CoreError::Invalid { msg: "bad file descriptor".into() });
        }
        // SAFETY: the caller guarantees `fd` is open for the duration of this call; we dup it.
        let owned = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
        let mut f = std::fs::File::from(owned);
        let size = f.metadata()?.len();
        let dest = self.cache_file("motion", &local_id, size, "mp4")?;
        let motion_dir = self.cache_dir().join("motion");
        let (out, id) = (dest.clone(), local_id.clone());
        let offset = tokio::task::spawn_blocking(move || -> std::io::Result<i64> {
            let off = probe_motion_file(&mut f, size)?;
            if off >= 0 && !out.exists() {
                f.seek(SeekFrom::Start(off as u64))?;
                let tmp = tmp_name(&out);
                let want = size - off as u64;
                let copied = std::fs::File::create(&tmp).and_then(|mut t| std::io::copy(&mut f.by_ref().take(want), &mut t));
                match copied {
                    Ok(n) if n == want => {
                        if let Err(e) = std::fs::rename(&tmp, &out) {
                            let _ = std::fs::remove_file(&tmp);
                            if !out.exists() {
                                return Err(e);
                            }
                        }
                    }
                    other => {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(other.err().unwrap_or_else(|| std::io::Error::other("short copy")));
                    }
                }
            }
            Ok(off)
        })
        .await
        .map_err(|e| CoreError::Io { msg: e.to_string() })??;
        self.db().set_local_motion_offset(&id, offset)?;
        if offset < 0 {
            return Ok(None);
        }
        self.prune_cache(&motion_dir, MOTION_CACHE_MAX, &dest);
        Ok(Some(dest.to_string_lossy().into()))
    }

    pub async fn download_remote(&self, path: String, dest_path: String) -> Result<u64> {
        self.dav()?.download(&path, Path::new(&dest_path)).await
    }

    // ---------- shared metadata index ----------

    /// Publish this device's resolved dates/thumbnails to PikPak.
    pub async fn push_index(&self) -> Result<u32> {
        let dav = self.dav()?;
        let root = self.root_path()?;
        let rows = self.db().remote_rows_for_index()?;
        let entries: Vec<IndexEntry> = rows
            .into_iter()
            .map(|r| IndexEntry {
                p: r.path,
                s: r.size,
                t: r.taken_at,
                ds: r.date_source.map(|d| d.as_str().to_string()),
                th: r.thumb_key,
                mo: r.motion_offset,
                pt: if r.pair_src.as_deref() == Some("explicit") { r.paired_to } else { None },
            })
            .collect();
        let n = entries.len() as u32;
        let file = IndexFile { version: VERSION, device_id: self.device_id.clone(), updated_at: db::now(), entries };
        let dir = naming::join(&naming::meta_dir(&root), "index");
        self.ensure_dir(&dav, &dir).await?;
        dav.put_bytes(&naming::join(&dir, &format!("{}.json", self.device_id)), serde_json::to_vec(&file)?)
            .await?;
        Ok(n)
    }

    /// Merge every device's index into local rows (only fills gaps for files we have scanned).
    pub async fn pull_index(&self) -> Result<u32> {
        let dav = self.dav()?;
        let root = self.root_path()?;
        let dir = naming::join(&naming::meta_dir(&root), "index");
        let files = match dav.list(&dir).await {
            Ok(v) => v,
            Err(CoreError::NotFound { .. }) => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut merged = 0;
        for f in files.into_iter().filter(|f| !f.is_dir && f.path.ends_with(".json")) {
            let bytes = match dav.get_bytes(&f.path).await {
                Ok(b) => b,
                Err(e) => {
                    self.log(format!("index {}: {e}", f.path));
                    continue;
                }
            };
            let Ok(idx) = serde_json::from_slice::<IndexFile>(&bytes) else { continue };
            let db = self.db();
            for e in &idx.entries {
                if db.merge_index_entry(e)? {
                    merged += 1;
                }
            }
        }
        self.db().pair_remote(None)?;
        Ok(merged)
    }

    // ---------- timeline ----------

    pub fn timeline(&self, cursor: Option<TimelineCursor>, limit: u32) -> Result<TimelinePage> {
        let db = self.db();
        let videos = db.load_settings()?.backup_videos;
        db.timeline(cursor.as_ref(), limit.clamp(1, 2000), videos)
    }
}

/// Bytes of `path` from `offset` to the end.
fn slice_file(path: &Path, offset: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut v = vec![];
    f.read_to_end(&mut v)?;
    Ok(v)
}

/// For a companion file: the main asset's PikPak file name with the companion's extension.
/// Short token that differs on every upload try of the same asset.
fn upload_token(local_id: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let digest = Sha1::digest(format!("{local_id}\n{nanos}").as_bytes());
    digest[..4].iter().map(|b| format!("{b:02x}")).collect()
}

fn companion_name(db: &Db, row: &LocalRow) -> Result<Option<String>> {
    let Some(main_id) = &row.companion_of else { return Ok(None) };
    let Some(main) = db.local(main_id)? else { return Ok(None) };
    let Some(main_path) = main.remote_path else { return Ok(None) };
    let main_name = naming::file_name(&main_path);
    let stem = main_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(main_name);
    Ok(Some(match row.name.rsplit_once('.') {
        Some((_, ext)) => format!("{stem}.{ext}"),
        None => stem.to_string(),
    }))
}
