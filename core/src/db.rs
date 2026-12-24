//! SQLite index of device assets and PikPak items.

use std::collections::{BTreeSet, HashSet};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;
use crate::pairing;
use crate::types::*;

pub mod state {
    pub const PENDING: &str = "pending";
    pub const UPLOADING: &str = "uploading";
    pub const VERIFIED: &str = "verified";
    /// Same name + size already present in PikPak (e.g. Google Takeout).
    pub const MATCHED: &str = "matched";
    pub const FAILED: &str = "failed";
    /// Removed from the device after backup ("Free up space").
    pub const DELETED_LOCAL: &str = "deleted_local";
    /// User deleted the PikPak copy on purpose; do not upload again.
    pub const EXCLUDED: &str = "excluded";
}
use state::*;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS backup_folders(
  local_folder_id TEXT PRIMARY KEY,
  local_name TEXT NOT NULL,
  remote_name TEXT NOT NULL,
  enabled INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS local_assets(
  local_id TEXT PRIMARY KEY,
  folder_id TEXT NOT NULL,
  name TEXT NOT NULL,
  size INTEGER NOT NULL,
  kind TEXT NOT NULL,
  taken_at INTEGER NOT NULL,
  modified_at INTEGER NOT NULL,
  state TEXT NOT NULL DEFAULT 'pending',
  remote_path TEXT,
  error TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  seen_gen INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL,
  companion_of TEXT,
  motion_offset INTEGER
);
CREATE INDEX IF NOT EXISTS la_state ON local_assets(state);
CREATE INDEX IF NOT EXISTS la_taken ON local_assets(taken_at);
CREATE INDEX IF NOT EXISTS la_name_size ON local_assets(name COLLATE NOCASE, size);
CREATE INDEX IF NOT EXISTS la_folder ON local_assets(folder_id);
CREATE INDEX IF NOT EXISTS la_remote_path ON local_assets(remote_path);
CREATE TABLE IF NOT EXISTS remote_items(
  path TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime INTEGER,
  etag TEXT,
  kind TEXT NOT NULL,
  taken_at INTEGER,
  date_source TEXT,
  thumb_key TEXT,
  origin TEXT NOT NULL,
  local_id TEXT,
  sidecar TEXT,
  scan_gen INTEGER NOT NULL DEFAULT 0,
  date_tries INTEGER NOT NULL DEFAULT 0,
  paired_to TEXT,
  pair_src TEXT,
  motion_offset INTEGER,
  duration_ms INTEGER
);
CREATE INDEX IF NOT EXISTS ri_name_size ON remote_items(name COLLATE NOCASE, size);
CREATE INDEX IF NOT EXISTS ri_taken ON remote_items(taken_at);
CREATE INDEX IF NOT EXISTS ri_local ON remote_items(local_id);
CREATE TABLE IF NOT EXISTS scan_roots(path TEXT PRIMARY KEY, enabled INTEGER NOT NULL, last_scan INTEGER);
"#;

/// Bump when date resolution can find dates it missed before.
const DATE_RULES_REV: i64 = 3;
/// rev 1: rate limits no longer count as attempts; give back the ones they used up.
const UPLOAD_RETRY_REV: i64 = 1;
/// Seconds a failed upload waits before it is tried again.
pub const FAILED_COOLDOWN_SECS: i64 = 300;

/// Failed date reads per item before it waits for the next PikPak scan.
const MAX_DATE_TRIES: i64 = 3;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub struct Db {
    pub conn: Connection,
}

#[derive(Debug, Clone)]
pub struct LocalRow {
    pub local_id: String,
    pub folder_id: String,
    pub name: String,
    pub size: u64,
    pub kind: MediaKind,
    pub taken_at: i64,
    pub state: String,
    pub remote_path: Option<String>,
    pub companion_of: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RemoteRow {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub mtime: Option<i64>,
    pub kind: MediaKind,
    pub taken_at: Option<i64>,
    pub date_source: Option<DateSource>,
    pub thumb_key: Option<String>,
    pub sidecar: Option<String>,
    pub paired_to: Option<String>,
    /// `explicit` (recorded by an upload) or `inferred` (matched by name and time).
    pub pair_src: Option<String>,
    /// Byte offset of the embedded video in a Motion Photo; -1 means checked, none.
    pub motion_offset: Option<i64>,
    pub duration_ms: Option<u64>,
}

fn remote_from_row(r: &rusqlite::Row) -> rusqlite::Result<RemoteRow> {
    Ok(RemoteRow {
        path: r.get(0)?,
        name: r.get(1)?,
        size: r.get::<_, i64>(2)? as u64,
        mtime: r.get(3)?,
        kind: MediaKind::parse(&r.get::<_, String>(4)?),
        taken_at: r.get(5)?,
        date_source: r.get::<_, Option<String>>(6)?.and_then(|s| DateSource::parse(&s)),
        thumb_key: r.get(7)?,
        sidecar: r.get(8)?,
        paired_to: r.get(9)?,
        pair_src: r.get(10)?,
        motion_offset: r.get(11)?,
        duration_ms: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
    })
}
const REMOTE_COLS: &str = "path, name, size, mtime, kind, taken_at, date_source, thumb_key, sidecar, paired_to, pair_src, motion_offset, duration_ms";

fn local_from_row(r: &rusqlite::Row) -> rusqlite::Result<LocalRow> {
    Ok(LocalRow {
        local_id: r.get(0)?,
        folder_id: r.get(1)?,
        name: r.get(2)?,
        size: r.get::<_, i64>(3)? as u64,
        kind: MediaKind::parse(&r.get::<_, String>(4)?),
        taken_at: r.get(5)?,
        state: r.get(6)?,
        remote_path: r.get(7)?,
        companion_of: r.get(8)?,
    })
}
const LOCAL_COLS: &str = "local_id, folder_id, name, size, kind, taken_at, state, remote_path, companion_of";

impl Db {
    pub fn open(path: &str) -> Result<Db> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Db> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Db> {
        conn.execute_batch(SCHEMA)?;
        // Databases created before Live Photo support lack companion_of.
        let has_companion: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('local_assets') WHERE name='companion_of'")?
            .exists([])?;
        if !has_companion {
            conn.execute_batch("ALTER TABLE local_assets ADD COLUMN companion_of TEXT;")?;
        }
        conn.execute_batch("CREATE INDEX IF NOT EXISTS la_companion ON local_assets(companion_of);")?;
        let has_date_tries: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('remote_items') WHERE name='date_tries'")?
            .exists([])?;
        if !has_date_tries {
            conn.execute_batch("ALTER TABLE remote_items ADD COLUMN date_tries INTEGER NOT NULL DEFAULT 0;")?;
        }
        let has_pairs: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('remote_items') WHERE name='paired_to'")?
            .exists([])?;
        if !has_pairs {
            conn.execute_batch(
                "ALTER TABLE remote_items ADD COLUMN paired_to TEXT;
                 ALTER TABLE remote_items ADD COLUMN pair_src TEXT;
                 ALTER TABLE remote_items ADD COLUMN motion_offset INTEGER;
                 ALTER TABLE remote_items ADD COLUMN duration_ms INTEGER;",
            )?;
        }
        let has_local_motion: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('local_assets') WHERE name='motion_offset'")?
            .exists([])?;
        if !has_local_motion {
            conn.execute_batch("ALTER TABLE local_assets ADD COLUMN motion_offset INTEGER;")?;
        }
        let has_upload_path: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('local_assets') WHERE name='upload_path'")?
            .exists([])?;
        if !has_upload_path {
            conn.execute_batch("ALTER TABLE local_assets ADD COLUMN upload_path TEXT;")?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS ri_paired ON remote_items(paired_to);",
        )?;
        let mut db = Db { conn };
        if !has_pairs {
            db.backfill_explicit_pairs()?;
        }
        // Items that fell back to the modified time get another look whenever the date rules
        // improve (rev 2: failed reads were stored as mtime; rev 3: Buddhist Era file names).
        let rev = db.get_setting("date_rules")?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        if rev < DATE_RULES_REV {
            db.conn.execute("UPDATE remote_items SET taken_at=NULL, date_source=NULL WHERE date_source='mtime'", [])?;
            db.set_setting("date_rules", &DATE_RULES_REV.to_string())?;
        }
        let rev = db.get_setting("upload_retry")?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        if rev < UPLOAD_RETRY_REV {
            db.conn.execute(
                "UPDATE local_assets SET attempts=0 WHERE state='failed' AND error LIKE '%HTTP 429%'",
                [],
            )?;
            db.conn.execute("DELETE FROM settings WHERE key='upload_concurrency'", [])?;
            db.set_setting("upload_retry", &UPLOAD_RETRY_REV.to_string())?;
        }
        Ok(db)
    }

    // ---- settings ----

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Result<Settings> {
        let d = Settings::default();
        let get = |k: &str| self.get_setting(k);
        let b = |v: Option<String>, def: bool| v.map(|s| s == "1").unwrap_or(def);
        Ok(Settings {
            root_name: get("root_name")?.unwrap_or(d.root_name),
            wifi_only: b(get("wifi_only")?, d.wifi_only),
            charging_only: b(get("charging_only")?, d.charging_only),
            min_battery_percent: get("min_battery_percent")?
                .and_then(|s| s.parse().ok())
                .unwrap_or(d.min_battery_percent),
            schedule_enabled: b(get("schedule_enabled")?, d.schedule_enabled),
            schedule_time_minutes: get("schedule_time_minutes")?
                .and_then(|s| s.parse().ok())
                .filter(|m| *m < 1440)
                .unwrap_or(d.schedule_time_minutes),
            backup_new_media: b(get("backup_new_media")?, d.backup_new_media),
            backup_videos: b(get("backup_videos")?, d.backup_videos),
            motion_autoplay: b(get("motion_autoplay")?, d.motion_autoplay),
        })
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        let bs = |v: bool| if v { "1" } else { "0" };
        self.set_setting("root_name", &s.root_name)?;
        self.set_setting("wifi_only", bs(s.wifi_only))?;
        self.set_setting("charging_only", bs(s.charging_only))?;
        self.set_setting("min_battery_percent", &s.min_battery_percent.to_string())?;
        self.set_setting("schedule_enabled", bs(s.schedule_enabled))?;
        self.set_setting("schedule_time_minutes", &s.schedule_time_minutes.to_string())?;
        self.set_setting("backup_new_media", bs(s.backup_new_media))?;
        self.set_setting("backup_videos", bs(s.backup_videos))?;
        self.set_setting("motion_autoplay", bs(s.motion_autoplay))?;
        Ok(())
    }

    // ---- backup folders ----

    pub fn list_folders(&self) -> Result<Vec<BackupFolder>> {
        let mut st = self.conn.prepare(
            "SELECT local_folder_id, local_name, remote_name, enabled FROM backup_folders ORDER BY local_name",
        )?;
        let rows = st.query_map([], |r| {
            Ok(BackupFolder {
                local_folder_id: r.get(0)?,
                local_name: r.get(1)?,
                remote_name: r.get(2)?,
                enabled: r.get::<_, i64>(3)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn upsert_folder(&self, f: &BackupFolder) -> Result<()> {
        self.conn.execute(
            "INSERT INTO backup_folders(local_folder_id, local_name, remote_name, enabled) VALUES(?1,?2,?3,?4)
             ON CONFLICT(local_folder_id) DO UPDATE SET local_name=excluded.local_name,
             remote_name=excluded.remote_name, enabled=excluded.enabled",
            params![f.local_folder_id, f.local_name, f.remote_name, f.enabled as i64],
        )?;
        Ok(())
    }

    pub fn remove_folder(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM backup_folders WHERE local_folder_id=?1", [id])?;
        Ok(())
    }

    pub fn folder(&self, id: &str) -> Result<Option<BackupFolder>> {
        Ok(self.list_folders()?.into_iter().find(|f| f.local_folder_id == id))
    }

    // ---- local assets ----

    pub fn next_local_gen(&self) -> Result<i64> {
        let g = self.get_setting("local_gen")?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0) + 1;
        self.set_setting("local_gen", &g.to_string())?;
        Ok(g)
    }

    pub fn upsert_local_assets(&mut self, folder_id: &str, gen: i64, assets: &[LocalAssetInput]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut sel = tx.prepare("SELECT size, state FROM local_assets WHERE local_id=?1")?;
            let mut ins = tx.prepare(
                "INSERT INTO local_assets(local_id, folder_id, name, size, kind, taken_at, modified_at, state, seen_gen, updated_at, companion_of)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,'pending',?8,?9,?10)",
            )?;
            let mut touch = tx.prepare(
                "UPDATE local_assets SET seen_gen=?2, name=?3, taken_at=?4, modified_at=?5, folder_id=?6, companion_of=?7 WHERE local_id=?1",
            )?;
            let mut changed = tx.prepare(
                "UPDATE local_assets SET seen_gen=?2, name=?3, size=?4, taken_at=?5, modified_at=?6,
                 state='pending', remote_path=NULL, error=NULL, attempts=0, updated_at=?7, folder_id=?8, companion_of=?9 WHERE local_id=?1",
            )?;
            // Backed-up copies carry the device date into the shared index: keep it in step.
            let mut sync_remote = tx.prepare(
                "UPDATE remote_items SET taken_at=?2 WHERE local_id=?1 AND date_source='device' AND taken_at IS NOT ?2",
            )?;
            let ts = now();
            for a in assets {
                let existing: Option<(i64, String)> =
                    sel.query_row([&a.local_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
                match existing {
                    None => {
                        ins.execute(params![
                            a.local_id, folder_id, a.file_name, a.size as i64, a.kind.as_str(),
                            a.taken_at, a.modified_at, gen, ts, a.companion_of
                        ])?;
                    }
                    Some((size, st)) if size as u64 != a.size && st != UPLOADING => {
                        // Edited on device: back it up again.
                        changed.execute(params![
                            a.local_id, gen, a.file_name, a.size as i64, a.taken_at, a.modified_at, ts, folder_id,
                            a.companion_of
                        ])?;
                    }
                    Some((_, st)) => {
                        if st == DELETED_LOCAL {
                            // Reappeared (e.g. restored from Recently Deleted).
                            tx.execute(
                                "UPDATE local_assets SET state='verified' WHERE local_id=?1 AND remote_path IS NOT NULL",
                                [&a.local_id],
                            )?;
                        }
                        touch.execute(params![a.local_id, gen, a.file_name, a.taken_at, a.modified_at, folder_id, a.companion_of])?;
                        sync_remote.execute(params![a.local_id, a.taken_at])?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Rows of `folder_id` not seen in generation `gen` have left the device.
    pub fn finish_local_gen(&mut self, folder_id: &str, gen: i64) -> Result<u64> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE remote_items SET local_id=NULL WHERE local_id IN
             (SELECT local_id FROM local_assets WHERE folder_id=?1 AND seen_gen<?2)",
            params![folder_id, gen],
        )?;
        // Backed-up ones stay as history (state deleted_local); the rest are forgotten.
        tx.execute(
            "UPDATE local_assets SET state='deleted_local', updated_at=?3
             WHERE folder_id=?1 AND seen_gen<?2 AND state IN ('verified','matched','deleted_local')",
            params![folder_id, gen, now()],
        )?;
        let n = tx.execute(
            "DELETE FROM local_assets WHERE folder_id=?1 AND seen_gen<?2 AND state NOT IN ('verified','matched','deleted_local','uploading')",
            params![folder_id, gen],
        )?;
        tx.commit()?;
        Ok(n as u64)
    }

    pub fn companions(&self, main_id: &str) -> Result<Vec<LocalRow>> {
        let mut st = self.conn.prepare(&format!("SELECT {LOCAL_COLS} FROM local_assets WHERE companion_of=?1"))?;
        let rows = st.query_map([main_id], local_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// PikPak videos that belong to the still at `still_path`: Live Photo companions it was uploaded
    /// with, plus indexed videos paired to it (explicitly or by inference).
    pub fn paired_videos(&self, still_path: &str) -> Result<Vec<String>> {
        let mut out = self.companion_remote_paths(still_path)?;
        let mut st = self.conn.prepare("SELECT path FROM remote_items WHERE paired_to=?1")?;
        for p in st.query_map([still_path], |r| r.get::<_, String>(0))? {
            let p = p?;
            if !out.contains(&p) {
                out.push(p);
            }
        }
        Ok(out)
    }

    /// PikPak paths of companion files (Live Photo videos) uploaded for the assets at `paths`.
    pub fn companion_remote_paths(&self, main_remote_path: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT c.remote_path FROM local_assets c JOIN local_assets m ON c.companion_of=m.local_id
             WHERE m.remote_path=?1 AND c.remote_path IS NOT NULL AND c.state IN ('verified','matched','deleted_local')",
        )?;
        let rows = st.query_map([main_remote_path], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Record explicit pairs: PikPak videos that were uploaded as the companion of a backed-up
    /// photo whose own PikPak copy is indexed. Returns the number of rows paired.
    pub fn backfill_explicit_pairs(&mut self) -> Result<u64> {
        let tx = self.conn.transaction()?;
        let n = backfill_explicit_pairs_in(&tx)?;
        tx.commit()?;
        Ok(n)
    }

    /// Recompute Live Photo pairs in one transaction. `None` is the full pass; `Some(paths)` only
    /// recomputes inferred pairs in the `(folder, stem)` groups of `paths`. Explicit pairs are never
    /// replaced by inference; a pair whose still is no longer indexed is released. Returns the
    /// number of videos paired by inference.
    pub fn pair_remote(&mut self, scope: Option<&[String]>) -> Result<u64> {
        let groups: Option<HashSet<(String, String)>> =
            scope.map(|ps| ps.iter().map(|p| pairing::group_key(p, crate::naming::file_name(p))).collect());
        if groups.as_ref().is_some_and(|g| g.is_empty()) {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut n = 0u64;
        {
            const CLEAR: &str = "UPDATE remote_items SET paired_to=NULL, pair_src=NULL
                 WHERE (pair_src='inferred' OR (paired_to IS NOT NULL AND paired_to NOT IN (SELECT path FROM remote_items)))";
            match &groups {
                None => {
                    tx.execute(CLEAR, [])?;
                    backfill_explicit_pairs_in(&tx)?;
                }
                Some(g) => {
                    let mut clear = tx.prepare(&format!("{CLEAR} AND path=?1"))?;
                    for r in group_rows(&tx, g)? {
                        clear.execute([&r.path])?;
                    }
                }
            }
            let rows = match &groups {
                None => {
                    let mut st = tx.prepare(&format!(
                        "SELECT {REMOTE_COLS} FROM remote_items WHERE date_source IS NOT NULL
                           AND date_source NOT IN ('mtime','filename')"
                    ))?;
                    let rows = st.query_map([], remote_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
                    rows
                }
                Some(g) => group_rows(&tx, g)?,
            };
            let targeted: HashSet<String> = tx
                .prepare("SELECT DISTINCT paired_to FROM remote_items WHERE paired_to IS NOT NULL")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let (mut stills, mut videos) = (vec![], vec![]);
            for r in rows {
                match r.kind {
                    MediaKind::Photo if !targeted.contains(&r.path) => stills.push(candidate(r)),
                    MediaKind::Video if r.paired_to.is_none() => videos.push(candidate(r)),
                    _ => {}
                }
            }
            let mut upd =
                tx.prepare("UPDATE remote_items SET paired_to=?2, pair_src='inferred' WHERE path=?1 AND paired_to IS NULL")?;
            for (video, still) in pairing::infer(&stills, &videos) {
                n += upd.execute(params![video, still])? as u64;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// The app uploaded `video_path` as the Live Photo video of the still at `still_path`.
    pub fn set_explicit_pair(&self, video_path: &str, still_path: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let n = tx.execute(
            "UPDATE remote_items SET paired_to=?2, pair_src='explicit'
             WHERE path=?1 AND kind='video' AND EXISTS (SELECT 1 FROM remote_items WHERE path=?2)",
            params![video_path, still_path],
        )?;
        if n > 0 {
            // A still never has an inferred and an explicit video at once.
            tx.execute(
                "UPDATE remote_items SET paired_to=NULL, pair_src=NULL
                 WHERE paired_to=?2 AND pair_src='inferred' AND path!=?1",
                params![video_path, still_path],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn local(&self, local_id: &str) -> Result<Option<LocalRow>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {LOCAL_COLS} FROM local_assets WHERE local_id=?1"),
                [local_id],
                local_from_row,
            )
            .optional()?)
    }

    /// Pending assets in enabled folders, oldest first. A failed one waits out
    /// [`FAILED_COOLDOWN_SECS`] first, so a backup run does not retry it straight away.
    pub fn pending_uploads(&self, limit: u32, include_videos: bool) -> Result<Vec<LocalRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {LOCAL_COLS} FROM local_assets l
             JOIN backup_folders f ON f.local_folder_id=l.folder_id AND f.enabled=1
             WHERE (l.state='pending' OR (l.state='failed' AND l.attempts<5 AND l.updated_at<=?3))
               AND (?2=1 OR l.kind='photo' OR l.companion_of IS NOT NULL)
             ORDER BY l.state='failed', l.companion_of IS NOT NULL, l.taken_at ASC LIMIT ?1"
        ))?;
        let rows = st.query_map(params![limit, include_videos as i64, now() - FAILED_COOLDOWN_SECS], local_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_local_state(&self, local_id: &str, state: &str, remote_path: Option<&str>, error: Option<&str>) -> Result<()> {
        let bump = if state == FAILED { 1 } else { 0 };
        self.conn.execute(
            "UPDATE local_assets SET state=?2, remote_path=COALESCE(?3, remote_path), error=?4,
             attempts=attempts+?5, updated_at=?6 WHERE local_id=?1",
            params![local_id, state, remote_path, error, bump, now()],
        )?;
        Ok(())
    }

    /// Failed because the server rate-limited us: not the file's fault, so it does not use up
    /// one of its attempts.
    pub fn set_rate_limited(&self, local_id: &str, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE local_assets SET state=?2, error=?3, updated_at=?4 WHERE local_id=?1",
            params![local_id, FAILED, error, now()],
        )?;
        Ok(())
    }

    /// Where the current upload's bytes go before they are moved to `remote_path`.
    pub fn set_upload_path(&self, local_id: &str, path: Option<&str>) -> Result<()> {
        self.conn.execute("UPDATE local_assets SET upload_path=?2 WHERE local_id=?1", params![local_id, path])?;
        Ok(())
    }

    pub fn upload_path(&self, local_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT upload_path FROM local_assets WHERE local_id=?1", [local_id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn reset_stale_uploads(&self) -> Result<u64> {
        Ok(self.conn.execute("UPDATE local_assets SET state='pending' WHERE state='uploading'", [])? as u64)
    }

    /// Give every failed upload a fresh set of attempts and end its cooldown. It stays failed,
    /// with its error, until the retry replaces it.
    pub fn retry_failed(&self) -> Result<u64> {
        Ok(self.conn.execute("UPDATE local_assets SET attempts=0, updated_at=0 WHERE state='failed'", [])? as u64)
    }

    pub fn status(&self) -> Result<BackupStatus> {
        let one = |sql: &str| -> Result<(u64, u64)> {
            Ok(self.conn.query_row(sql, [], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, Option<i64>>(1)?.unwrap_or(0) as u64))
            })?)
        };
        // Counts are per photo/video; a Live Photo's video is part of its photo.
        let (total, _) = one("SELECT COUNT(*), 0 FROM local_assets WHERE state!='deleted_local' AND companion_of IS NULL")?;
        let (pending, pending_bytes) = one(
            "SELECT COUNT(DISTINCT COALESCE(l.companion_of, l.local_id)), SUM(l.size) FROM local_assets l JOIN backup_folders f
             ON f.local_folder_id=l.folder_id AND f.enabled=1 WHERE l.state IN ('pending','failed')",
        )?;
        let (uploading, _) =
            one("SELECT COUNT(DISTINCT COALESCE(companion_of, local_id)), 0 FROM local_assets WHERE state='uploading'")?;
        let (backed_up, _) =
            one("SELECT COUNT(*), 0 FROM local_assets WHERE state IN ('verified','matched') AND companion_of IS NULL")?;
        // Same rule as `pending_uploads`: a failure in a folder (or of a kind) that is no longer
        // backed up is never retried, so it must not be reported as one.
        let videos = self.load_settings()?.backup_videos as i64;
        let failed_from = "FROM local_assets l JOIN backup_folders f ON f.local_folder_id=l.folder_id AND f.enabled=1
             WHERE l.state='failed' AND (?1=1 OR l.kind='photo' OR l.companion_of IS NOT NULL)";
        let failed = self.conn.query_row(
            &format!("SELECT COUNT(DISTINCT COALESCE(l.companion_of, l.local_id)) {failed_from}"),
            [videos],
            |r| r.get::<_, i64>(0),
        )? as u64;
        let failures = self
            .conn
            .prepare(&format!("SELECT l.name, COALESCE(l.error, '') {failed_from} ORDER BY l.updated_at DESC, l.name LIMIT 3"))?
            .query_map([videos], |r| Ok(UploadFailure { file_name: r.get(0)?, error: r.get(1)? }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(BackupStatus {
            total_local: total,
            pending,
            pending_bytes,
            uploading,
            backed_up,
            failed,
            freeable_bytes: self.conn.query_row(
                "SELECT COALESCE(SUM(size),0) FROM local_assets WHERE state IN ('verified','matched')",
                [],
                |r| r.get::<_, i64>(0),
            )? as u64,
            freeable_count: backed_up,
            failures,
        })
    }

    pub fn cleanup_candidates(&self) -> Result<CleanupPlan> {
        let mut st = self.conn.prepare(
            "SELECT l.local_id, l.size FROM local_assets l
             JOIN remote_items r ON r.path=l.remote_path AND r.size=l.size
             WHERE l.state IN ('verified','matched') AND l.companion_of IS NULL
               AND NOT EXISTS (SELECT 1 FROM local_assets c WHERE c.companion_of=l.local_id AND c.state!='deleted_local'
                 AND (c.state NOT IN ('verified','matched')
                      OR NOT EXISTS (SELECT 1 FROM remote_items rc WHERE rc.path=c.remote_path AND rc.size=c.size)))
             ORDER BY l.taken_at",
        )?;
        let mut ids = vec![];
        let mut total = 0u64;
        for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (id, sz) = row?;
            ids.push(id);
            total += sz as u64;
        }
        Ok(CleanupPlan { local_ids: ids, total_bytes: total })
    }

    pub fn mark_deleted_locally(&mut self, ids: &[String]) -> Result<u64> {
        let tx = self.conn.transaction()?;
        let mut n = 0;
        for id in ids {
            n += tx.execute(
                "UPDATE local_assets SET state='deleted_local', updated_at=?2 WHERE local_id=?1 AND state IN ('verified','matched')",
                params![id, now()],
            )?;
            tx.execute("UPDATE remote_items SET local_id=NULL WHERE local_id=?1", [id])?;
            tx.execute(
                "UPDATE remote_items SET local_id=NULL WHERE local_id IN (SELECT local_id FROM local_assets WHERE companion_of=?1)",
                [id],
            )?;
            tx.execute(
                "UPDATE local_assets SET state='deleted_local', updated_at=?2 WHERE companion_of=?1 AND state IN ('verified','matched')",
                params![id, now()],
            )?;
        }
        tx.commit()?;
        Ok(n as u64)
    }

    // ---- remote items ----

    pub fn remote_exists(&self, path: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM remote_items WHERE path=?1", [path], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn remote(&self, path: &str) -> Result<Option<RemoteRow>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {REMOTE_COLS} FROM remote_items WHERE path=?1"),
                [path],
                remote_from_row,
            )
            .optional()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_remote(
        &self,
        path: &str,
        name: &str,
        size: u64,
        mtime: Option<i64>,
        etag: Option<&str>,
        kind: MediaKind,
        origin: &str,
        scan_gen: i64,
    ) -> Result<()> {
        // A changed size means a different file: drop derived metadata.
        self.conn.execute(
            "INSERT INTO remote_items(path, name, size, mtime, etag, kind, origin, scan_gen)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(path) DO UPDATE SET
               taken_at = CASE WHEN remote_items.size=excluded.size THEN remote_items.taken_at ELSE NULL END,
               date_source = CASE WHEN remote_items.size=excluded.size THEN remote_items.date_source ELSE NULL END,
               thumb_key = CASE WHEN remote_items.size=excluded.size THEN remote_items.thumb_key ELSE NULL END,
               motion_offset = CASE WHEN remote_items.size=excluded.size THEN remote_items.motion_offset ELSE NULL END,
               duration_ms = CASE WHEN remote_items.size=excluded.size THEN remote_items.duration_ms ELSE NULL END,
               paired_to = CASE WHEN remote_items.size=excluded.size THEN remote_items.paired_to ELSE NULL END,
               pair_src = CASE WHEN remote_items.size=excluded.size THEN remote_items.pair_src ELSE NULL END,
               size=excluded.size, mtime=excluded.mtime, etag=excluded.etag, scan_gen=excluded.scan_gen,
               date_tries=0",
            params![path, name, size as i64, mtime, etag, kind.as_str(), origin, scan_gen],
        )?;
        Ok(())
    }

    pub fn record_backup(&self, local: &LocalRow, remote_path: &str, mtime: Option<i64>) -> Result<()> {
        let name = crate::naming::file_name(remote_path);
        self.conn.execute(
            "INSERT INTO remote_items(path, name, size, mtime, kind, taken_at, date_source, origin, local_id)
             VALUES(?1,?2,?3,?4,?5,?6,'device','backup',?7)
             ON CONFLICT(path) DO UPDATE SET size=excluded.size, mtime=excluded.mtime,
               taken_at=excluded.taken_at, date_source='device', local_id=excluded.local_id",
            params![remote_path, name, local.size as i64, mtime, local.kind.as_str(), local.taken_at, local.local_id],
        )?;
        Ok(())
    }

    pub fn set_remote_date(&self, path: &str, ts: i64, src: DateSource) -> Result<()> {
        self.conn.execute(
            "UPDATE remote_items SET taken_at=?2, date_source=?3 WHERE path=?1",
            params![path, ts, src.as_str()],
        )?;
        Ok(())
    }

    /// Record what a header read found; `None` leaves the stored value alone.
    pub fn set_remote_media_info(&self, path: &str, duration_ms: Option<u64>, motion_offset: Option<i64>) -> Result<()> {
        self.conn.execute(
            "UPDATE remote_items SET duration_ms=COALESCE(?2, duration_ms), motion_offset=COALESCE(?3, motion_offset)
             WHERE path=?1",
            params![path, duration_ms.map(|d| d as i64), motion_offset],
        )?;
        Ok(())
    }

    /// Record whether a device photo embeds a video (-1: checked, none).
    pub fn set_local_motion_offset(&self, local_id: &str, motion_offset: i64) -> Result<()> {
        self.conn.execute("UPDATE local_assets SET motion_offset=?2 WHERE local_id=?1", params![local_id, motion_offset])?;
        Ok(())
    }

    /// Unprobed photos whose names hint at a Motion Photo (`.MP.jpg`, `MVIMG_`).
    pub fn needs_motion_probe(&self, limit: u32) -> Result<Vec<RemoteRow>> {
        // LIKE is only a prefilter ('_' is a wildcard); the hint rule decides, before the limit.
        let mut st = self.conn.prepare(&format!(
            "SELECT {REMOTE_COLS} FROM remote_items WHERE kind='photo' AND motion_offset IS NULL
               AND (name LIKE '%.mp.jp%' OR name LIKE 'mvimg%')
             ORDER BY mtime DESC"
        ))?;
        let mut out = vec![];
        for r in st.query_map([], remote_from_row)? {
            if out.len() >= limit as usize {
                break;
            }
            let r = r?;
            if crate::motion::has_motion_name_hint(&r.name) {
                out.push(r);
            }
        }
        Ok(out)
    }

    pub fn set_remote_thumb(&self, path: &str, key: &str) -> Result<()> {
        self.conn.execute("UPDATE remote_items SET thumb_key=?2 WHERE path=?1", params![path, key])?;
        Ok(())
    }

    pub fn set_sidecar(&self, media_path: &str, json_path: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE remote_items SET sidecar=?2 WHERE path=?1",
            params![media_path, json_path],
        )?;
        Ok(())
    }

    /// Remove rows under `root` not refreshed by scan `gen`. Linked device assets go back to pending.
    pub fn sweep_remote(&mut self, root: &str, gen: i64) -> Result<u64> {
        // Exact prefix match (LIKE would treat '_' as a wildcard and ignore case).
        let prefix = format!("{}/", crate::naming::normalize(root).trim_end_matches('/'));
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE local_assets SET state='pending', remote_path=NULL WHERE state IN ('verified','matched')
             AND remote_path IN (SELECT path FROM remote_items WHERE substr(path,1,length(?1))=?1 AND scan_gen<?2)",
            params![prefix, gen],
        )?;
        let n = tx.execute(
            "DELETE FROM remote_items WHERE substr(path,1,length(?1))=?1 AND scan_gen<?2",
            params![prefix, gen],
        )?;
        tx.commit()?;
        Ok(n as u64)
    }

    /// PikPak copies vanished or changed: device items are no longer safe, back them up again.
    pub fn revert_missing(&mut self, items: &[(String, String)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for (local_id, path) in items {
            tx.execute(
                "UPDATE local_assets SET state='pending', remote_path=NULL WHERE local_id=?1",
                [local_id],
            )?;
            tx.execute("DELETE FROM remote_items WHERE path=?1", [path])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// User deleted PikPak copies on purpose.
    pub fn forget_remote(&mut self, paths: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for p in paths {
            tx.execute(
                "UPDATE local_assets SET state='excluded' WHERE remote_path=?1 AND state IN ('verified','matched')",
                [p],
            )?;
            tx.execute("DELETE FROM remote_items WHERE path=?1", [p])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Link device assets to PikPak items with identical name and size.
    pub fn match_local_to_remote(&mut self) -> Result<u64> {
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE local_assets SET state='matched', error=NULL,
               remote_path=(SELECT r.path FROM remote_items r WHERE r.name=local_assets.name COLLATE NOCASE AND r.size=local_assets.size LIMIT 1)
             WHERE state IN ('pending','failed') AND EXISTS
               (SELECT 1 FROM remote_items r WHERE r.name=local_assets.name COLLATE NOCASE AND r.size=local_assets.size)",
            [],
        )?;
        tx.execute(
            "UPDATE remote_items SET local_id=(SELECT l.local_id FROM local_assets l
               WHERE l.remote_path=remote_items.path AND l.state IN ('verified','matched') LIMIT 1)
             WHERE local_id IS NULL AND EXISTS (SELECT 1 FROM local_assets l
               WHERE l.remote_path=remote_items.path AND l.state IN ('verified','matched'))",
            [],
        )?;
        tx.commit()?;
        Ok(n as u64)
    }

    pub fn needs_date(&self, limit: u32) -> Result<Vec<RemoteRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {REMOTE_COLS} FROM remote_items WHERE date_source IS NULL AND date_tries < ?2
             ORDER BY date_tries, mtime DESC LIMIT ?1"
        ))?;
        let rows = st.query_map(params![limit, MAX_DATE_TRIES], remote_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Reading the file failed (network, server): leave the date unresolved for a later pass.
    pub fn date_read_failed(&self, path: &str) -> Result<()> {
        self.conn.execute("UPDATE remote_items SET date_tries=date_tries+1 WHERE path=?1", [path])?;
        Ok(())
    }

    pub fn remote_rows_for_index(&self) -> Result<Vec<RemoteRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {REMOTE_COLS} FROM remote_items
             WHERE (date_source IS NOT NULL AND date_source!='mtime') OR thumb_key IS NOT NULL
                OR motion_offset IS NOT NULL OR pair_src='explicit'"
        ))?;
        let rows = st.query_map([], remote_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- scan roots ----

    pub fn scan_roots(&self) -> Result<Vec<ScanRoot>> {
        let mut st = self.conn.prepare("SELECT path, enabled, last_scan FROM scan_roots ORDER BY path")?;
        let rows = st.query_map([], |r| {
            Ok(ScanRoot { path: r.get(0)?, enabled: r.get::<_, i64>(1)? != 0, last_scan: r.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_scan_root(&self, path: &str, enabled: bool) -> Result<()> {
        self.conn.execute(
            "INSERT INTO scan_roots(path, enabled) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET enabled=excluded.enabled",
            params![path, enabled as i64],
        )?;
        Ok(())
    }

    pub fn remove_scan_root(&self, path: &str) -> Result<()> {
        self.conn.execute("DELETE FROM scan_roots WHERE path=?1", [path])?;
        Ok(())
    }

    pub fn touch_scan_root(&self, path: &str) -> Result<()> {
        self.conn.execute("UPDATE scan_roots SET last_scan=?2 WHERE path=?1", params![path, now()])?;
        Ok(())
    }

    /// Is `path` already claimed by a backed-up or in-flight device asset?
    pub fn path_reserved(&self, path: &str, except_local_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM local_assets WHERE remote_path=?1 AND local_id!=?2
                 AND state IN ('uploading','verified','matched','deleted_local')",
                params![path, except_local_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Fill missing date/thumbnail/motion offset from another device's index entry, and adopt its
    /// explicit Live Photo pair unless this row already has one.
    pub fn merge_index_entry(&self, e: &crate::index::IndexEntry) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let n = tx.execute(
            "UPDATE remote_items SET
               taken_at = CASE WHEN (date_source IS NULL OR date_source='mtime') AND ?3 IS NOT NULL THEN ?3 ELSE taken_at END,
               date_source = CASE WHEN (date_source IS NULL OR date_source='mtime') AND ?3 IS NOT NULL THEN ?4 ELSE date_source END,
               thumb_key = COALESCE(thumb_key, ?5),
               motion_offset = COALESCE(motion_offset, ?6)
             WHERE path=?1 AND size=?2",
            params![e.p, e.s as i64, e.t, e.ds, e.th, e.mo],
        )?;
        if n > 0 {
            if let Some(still) = &e.pt {
                let paired = tx.execute(
                    "UPDATE remote_items SET paired_to=?3, pair_src='explicit'
                     WHERE path=?1 AND size=?2 AND kind='video' AND (pair_src IS NULL OR pair_src='inferred')
                       AND EXISTS (SELECT 1 FROM remote_items WHERE path=?3)",
                    params![e.p, e.s as i64, still],
                )?;
                if paired > 0 {
                    // A still never has an inferred and an explicit video at once.
                    tx.execute(
                        "UPDATE remote_items SET paired_to=NULL, pair_src=NULL
                         WHERE paired_to=?2 AND pair_src='inferred' AND path!=?1",
                        params![e.p, still],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(n > 0)
    }

    pub fn next_scan_gen(&self) -> Result<i64> {
        let g = self.get_setting("scan_gen")?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0) + 1;
        self.set_setting("scan_gen", &g.to_string())?;
        Ok(g)
    }

    // ---- timeline ----

    /// Device items show only when they are in PikPak or queued for backup (enabled folder, and
    /// videos only when video backup is on). PikPak items show unless linked to a device item.
    pub fn timeline(&self, cursor: Option<&TimelineCursor>, limit: u32, include_videos: bool) -> Result<TimelinePage> {
        let (ts, key) = match cursor {
            Some(c) => (c.taken_at, c.key.clone()),
            None => (i64::MAX, String::new()),
        };
        let mut st = self.conn.prepare(
            "SELECT key, local_id, remote_path, name, kind, size, taken_at, date_source, badge, motion FROM (
               SELECT 'l:'||local_id AS key, local_id, remote_path, name, kind, size, taken_at,
                 'device' AS date_source,
                 CASE COALESCE(
                     (SELECT c.state FROM local_assets c WHERE c.companion_of=m.local_id
                        AND m.state IN ('verified','matched') AND c.state IN ('uploading','failed','pending')
                      ORDER BY c.state='uploading' DESC, c.state='failed' DESC LIMIT 1),
                     m.state)
                   WHEN 'verified' THEN 'backed_up' WHEN 'matched' THEN 'backed_up'
                   WHEN 'uploading' THEN 'uploading' WHEN 'failed' THEN 'failed' ELSE 'not' END AS badge,
                 (EXISTS (SELECT 1 FROM local_assets c WHERE c.companion_of=m.local_id AND c.state!='deleted_local')
                  OR COALESCE(m.motion_offset,-1)>=0
                  OR EXISTS (SELECT 1 FROM remote_items r WHERE r.path=m.remote_path
                       AND (COALESCE(r.motion_offset,-1)>=0
                            OR EXISTS (SELECT 1 FROM remote_items v WHERE v.paired_to=r.path)))) AS motion
               FROM local_assets m WHERE state!='deleted_local' AND companion_of IS NULL
                 AND (state IN ('verified','matched','uploading')
                   OR ((?4=1 OR kind='photo') AND EXISTS
                     (SELECT 1 FROM backup_folders f WHERE f.local_folder_id=m.folder_id AND f.enabled=1)))
               UNION ALL
               SELECT 'r:'||path, NULL, path, name, kind, size, COALESCE(taken_at, mtime, 0), date_source, 'cloud',
                 (COALESCE(motion_offset,-1)>=0
                  OR EXISTS (SELECT 1 FROM remote_items v WHERE v.paired_to=remote_items.path)) AS motion
               FROM remote_items WHERE local_id IS NULL AND paired_to IS NULL
                 AND path NOT IN (SELECT remote_path FROM local_assets WHERE companion_of IS NOT NULL AND remote_path IS NOT NULL)
             ) WHERE taken_at < ?1 OR (taken_at = ?1 AND key < ?2)
             ORDER BY taken_at DESC, key DESC LIMIT ?3",
        )?;
        let rows = st.query_map(
            params![ts, key, limit, include_videos],
            |r| {
                let badge = match r.get::<_, String>(8)?.as_str() {
                    "backed_up" => Badge::BackedUp,
                    "uploading" => Badge::Uploading,
                    "failed" => Badge::Failed,
                    "cloud" => Badge::CloudOnly,
                    _ => Badge::NotBackedUp,
                };
                Ok(TimelineItem {
                    key: r.get(0)?,
                    local_id: r.get(1)?,
                    remote_path: r.get(2)?,
                    file_name: r.get(3)?,
                    kind: MediaKind::parse(&r.get::<_, String>(4)?),
                    size: r.get::<_, i64>(5)? as u64,
                    taken_at: r.get(6)?,
                    date_source: r.get::<_, Option<String>>(7)?.and_then(|s| DateSource::parse(&s)),
                    badge,
                    motion: r.get::<_, i64>(9)? != 0,
                })
            },
        )?;
        let items: Vec<TimelineItem> = rows.collect::<rusqlite::Result<_>>()?;
        let next = if items.len() as u32 == limit {
            items.last().map(|i| TimelineCursor { taken_at: i.taken_at, key: i.key.clone() })
        } else {
            None
        };
        Ok(TimelinePage { items, next })
    }
}

/// Explicit pairs from `local_assets.companion_of`: PikPak videos uploaded as the companion of a
/// backed-up photo whose own PikPak copy is indexed.
fn backfill_explicit_pairs_in(tx: &Connection) -> Result<u64> {
    let mut n = 0u64;
    let mut sel = tx.prepare(
        "SELECT c.remote_path, m.remote_path FROM local_assets c
         JOIN local_assets m ON m.local_id=c.companion_of
         JOIN remote_items rm ON rm.path=m.remote_path
         JOIN remote_items rv ON rv.path=c.remote_path
         WHERE c.companion_of IS NOT NULL AND c.state IN ('verified','matched','deleted_local')
           AND rv.kind='video'",
    )?;
    let pairs: Vec<(String, String)> =
        sel.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut upd = tx.prepare("UPDATE remote_items SET paired_to=?2, pair_src='explicit' WHERE path=?1")?;
    for (video, still) in pairs {
        n += upd.execute(params![video, still])? as u64;
    }
    Ok(n)
}

/// Rows in the given `(folder, lowercase stem)` groups.
fn group_rows(tx: &Connection, groups: &HashSet<(String, String)>) -> Result<Vec<RemoteRow>> {
    let parents: BTreeSet<&str> = groups.iter().map(|(p, _)| p.as_str()).collect();
    // Exact prefix match (LIKE would treat '_' as a wildcard), direct children only.
    let mut st = tx.prepare(&format!(
        "SELECT {REMOTE_COLS} FROM remote_items
         WHERE substr(path,1,length(?1))=?1 AND instr(substr(path,length(?1)+1),'/')=0"
    ))?;
    let mut out = vec![];
    for parent in parents {
        let prefix = if parent == "/" { "/".to_string() } else { format!("{parent}/") };
        for r in st.query_map([&prefix], remote_from_row)? {
            let r = r?;
            if groups.contains(&pairing::group_key(&r.path, &r.name)) {
                out.push(r);
            }
        }
    }
    Ok(out)
}

fn candidate(r: RemoteRow) -> pairing::Candidate {
    pairing::Candidate {
        path: r.path,
        name: r.name,
        kind: r.kind,
        size: r.size,
        taken_at: r.taken_at,
        date_source: r.date_source,
        duration_ms: r.duration_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_database_without_companion_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE local_assets(local_id TEXT PRIMARY KEY, folder_id TEXT NOT NULL, name TEXT NOT NULL,
                   size INTEGER NOT NULL, kind TEXT NOT NULL, taken_at INTEGER NOT NULL, modified_at INTEGER NOT NULL,
                   state TEXT NOT NULL DEFAULT 'pending', remote_path TEXT, error TEXT,
                   attempts INTEGER NOT NULL DEFAULT 0, seen_gen INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL);
                 INSERT INTO local_assets(local_id, folder_id, name, size, kind, taken_at, modified_at, state, updated_at)
                   VALUES('A','f','a.jpg',1,'photo',1,1,'verified',1);",
            )
            .unwrap();
        }
        let db = Db::open(path.to_str().unwrap()).unwrap();
        let a = db.local("A").unwrap().unwrap();
        assert_eq!(a.state, "verified");
        assert_eq!(a.companion_of, None);
        // Opening again is a no-op.
        drop(db);
        Db::open(path.to_str().unwrap()).unwrap();
    }

    #[test]
    fn upgrades_database_without_motion_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE local_assets(local_id TEXT PRIMARY KEY, folder_id TEXT NOT NULL, name TEXT NOT NULL,
                   size INTEGER NOT NULL, kind TEXT NOT NULL, taken_at INTEGER NOT NULL, modified_at INTEGER NOT NULL,
                   state TEXT NOT NULL DEFAULT 'pending', remote_path TEXT, error TEXT,
                   attempts INTEGER NOT NULL DEFAULT 0, seen_gen INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL,
                   companion_of TEXT);
                 CREATE TABLE remote_items(path TEXT PRIMARY KEY, name TEXT NOT NULL, size INTEGER NOT NULL, mtime INTEGER,
                   etag TEXT, kind TEXT NOT NULL, taken_at INTEGER, date_source TEXT, thumb_key TEXT, origin TEXT NOT NULL,
                   local_id TEXT, sidecar TEXT, scan_gen INTEGER NOT NULL DEFAULT 0, date_tries INTEGER NOT NULL DEFAULT 0);
                 INSERT INTO local_assets(local_id, folder_id, name, size, kind, taken_at, modified_at, state, remote_path, updated_at, companion_of)
                   VALUES('L','f','IMG_1.HEIC',10,'photo',1,1,'verified','/r/Cam/IMG_1.HEIC',1,NULL),
                         ('L#live','f','IMG_1.MOV',20,'video',1,1,'verified','/r/Cam/IMG_1.MOV',1,'L');
                 INSERT INTO remote_items(path, name, size, kind, origin)
                   VALUES('/r/Cam/IMG_1.HEIC','IMG_1.HEIC',10,'photo','backup'),
                         ('/r/Cam/IMG_1.MOV','IMG_1.MOV',20,'video','backup');",
            )
            .unwrap();
        }
        let db = Db::open(path.to_str().unwrap()).unwrap();
        let mov = db.remote("/r/Cam/IMG_1.MOV").unwrap().unwrap();
        assert_eq!(mov.paired_to.as_deref(), Some("/r/Cam/IMG_1.HEIC"));
        assert_eq!(mov.pair_src.as_deref(), Some("explicit"));
        let heic = db.remote("/r/Cam/IMG_1.HEIC").unwrap().unwrap();
        assert_eq!(heic.paired_to, None);
        // Opening again is a no-op.
        drop(db);
        let db = Db::open(path.to_str().unwrap()).unwrap();
        assert_eq!(db.remote("/r/Cam/IMG_1.MOV").unwrap().unwrap().pair_src.as_deref(), Some("explicit"));
    }

    #[test]
    fn settings_motion_autoplay_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        assert!(db.load_settings().unwrap().motion_autoplay);
        let mut s = db.load_settings().unwrap();
        s.motion_autoplay = false;
        db.save_settings(&s).unwrap();
        assert!(!db.load_settings().unwrap().motion_autoplay);
    }

    #[test]
    fn size_change_clears_motion_metadata() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_remote("/a.mov", "a.mov", 5, Some(1), None, MediaKind::Video, "scan", 1).unwrap();
        db.conn
            .execute(
                "UPDATE remote_items SET motion_offset=7, duration_ms=1000, paired_to='/a.heic', pair_src='inferred' WHERE path='/a.mov'",
                [],
            )
            .unwrap();
        db.upsert_remote("/a.mov", "a.mov", 5, Some(2), None, MediaKind::Video, "scan", 2).unwrap();
        let r = db.remote("/a.mov").unwrap().unwrap();
        assert_eq!((r.motion_offset, r.duration_ms, r.paired_to.as_deref()), (Some(7), Some(1000), Some("/a.heic")));
        db.upsert_remote("/a.mov", "a.mov", 6, Some(2), None, MediaKind::Video, "scan", 3).unwrap();
        let r = db.remote("/a.mov").unwrap().unwrap();
        assert_eq!((r.motion_offset, r.duration_ms, r.paired_to, r.pair_src), (None, None, None, None));
    }

    fn remote_date(db: &Db, path: &str) -> (Option<i64>, Option<String>) {
        db.conn
            .query_row("SELECT taken_at, date_source FROM remote_items WHERE path=?1", [path], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
    }

    #[test]
    fn reopens_modified_time_dates_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let db = Db::open(path.to_str().unwrap()).unwrap();
            db.conn.execute("DELETE FROM settings WHERE key='date_rules'", []).unwrap();
            db.upsert_remote("/a.jpg", "a.jpg", 1, Some(5), None, MediaKind::Photo, "scan", 1).unwrap();
            db.set_remote_date("/a.jpg", 5, DateSource::ModifiedTime).unwrap();
            db.upsert_remote("/b.jpg", "b.jpg", 1, Some(5), None, MediaKind::Photo, "scan", 1).unwrap();
            db.set_remote_date("/b.jpg", 1_600_000_000, DateSource::Exif).unwrap();
        }
        let db = Db::open(path.to_str().unwrap()).unwrap();
        assert_eq!(remote_date(&db, "/a.jpg"), (None, None));
        assert_eq!(remote_date(&db, "/b.jpg"), (Some(1_600_000_000), Some("exif".into())));
        // Genuinely undated files are not re-read on every launch.
        db.set_remote_date("/a.jpg", 5, DateSource::ModifiedTime).unwrap();
        drop(db);
        let db = Db::open(path.to_str().unwrap()).unwrap();
        assert_eq!(remote_date(&db, "/a.jpg"), (Some(5), Some("mtime".into())));
    }

    #[test]
    fn rate_limited_failures_get_their_attempts_back_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i.sqlite");
        let path = path.to_str().unwrap();
        {
            let mut db = Db::open(path).unwrap();
            let input = |id: &str| LocalAssetInput {
                local_id: id.into(),
                file_name: format!("{id}.jpg"),
                size: 1,
                kind: MediaKind::Photo,
                taken_at: 1,
                modified_at: 1,
                companion_of: None,
            };
            db.upsert_local_assets("f", 1, &[input("A"), input("B")]).unwrap();
            db.conn
                .execute_batch(
                    "UPDATE local_assets SET state='failed', attempts=5,
                       error='server returned HTTP 429 for PUT /x/A.jpg' WHERE local_id='A';
                     UPDATE local_assets SET state='failed', attempts=5, error='disk on fire' WHERE local_id='B';
                     INSERT OR REPLACE INTO settings(key, value) VALUES('upload_concurrency', '6');
                     DELETE FROM settings WHERE key='upload_retry';",
                )
                .unwrap();
        }
        let attempts = |db: &Db, id: &str| -> i64 {
            db.conn.query_row("SELECT attempts FROM local_assets WHERE local_id=?1", [id], |r| r.get(0)).unwrap()
        };
        let db = Db::open(path).unwrap();
        assert_eq!((attempts(&db, "A"), attempts(&db, "B")), (0, 5));
        assert_eq!(db.get_setting("upload_concurrency").unwrap(), None);

        // Only once: a later open leaves counted attempts alone.
        db.conn.execute("UPDATE local_assets SET attempts=5 WHERE local_id='A'", []).unwrap();
        drop(db);
        assert_eq!(attempts(&Db::open(path).unwrap(), "A"), 5);
    }

    #[test]
    fn corrected_device_date_follows_to_backed_up_copy() {
        let mut db = Db::open_in_memory().unwrap();
        let input = |t: i64| LocalAssetInput {
            local_id: "L".into(),
            file_name: "a.jpg".into(),
            size: 1,
            kind: MediaKind::Photo,
            taken_at: t,
            modified_at: 50,
            companion_of: None,
        };
        db.upsert_local_assets("f", 1, &[input(50)]).unwrap();
        let local = db.local("L").unwrap().unwrap();
        db.record_backup(&local, "/b/a.jpg", Some(60)).unwrap();
        db.upsert_remote("/x.jpg", "x.jpg", 1, Some(1), None, MediaKind::Photo, "scan", 1).unwrap();
        db.set_remote_date("/x.jpg", 7, DateSource::Exif).unwrap();
        db.conn.execute("UPDATE remote_items SET local_id='L' WHERE path='/x.jpg'", []).unwrap();

        db.upsert_local_assets("f", 2, &[input(1_600_000_000)]).unwrap();
        assert_eq!(remote_date(&db, "/b/a.jpg"), (Some(1_600_000_000), Some("device".into())));
        assert_eq!(remote_date(&db, "/x.jpg"), (Some(7), Some("exif".into())));
    }

    fn add(db: &Db, path: &str, kind: MediaKind, ts: i64, src: DateSource) {
        let name = crate::naming::file_name(path);
        db.upsert_remote(path, name, 1000, Some(1), None, kind, "scan", 1).unwrap();
        db.set_remote_date(path, ts, src).unwrap();
    }

    fn pair_of(db: &Db, path: &str) -> (Option<String>, Option<String>) {
        let r = db.remote(path).unwrap().unwrap();
        (r.paired_to, r.pair_src)
    }

    fn inferred(still: &str) -> (Option<String>, Option<String>) {
        (Some(still.into()), Some("inferred".into()))
    }

    #[test]
    fn scoped_pass_only_touches_its_group() {
        let mut db = Db::open_in_memory().unwrap();
        let t = 1_700_000_000;
        for g in ["A", "B"] {
            add(&db, &format!("/c/IMG_{g}.HEIC"), MediaKind::Photo, t, DateSource::Exif);
            add(&db, &format!("/c/IMG_{g}.MOV"), MediaKind::Video, t + 1, DateSource::VideoHeader);
        }
        assert_eq!(db.pair_remote(None).unwrap(), 2);
        assert_eq!(pair_of(&db, "/c/IMG_A.MOV"), inferred("/c/IMG_A.HEIC"));
        assert_eq!(pair_of(&db, "/c/IMG_B.MOV"), inferred("/c/IMG_B.HEIC"));

        // Both videos turn out to be from another day; only group A is recomputed.
        db.set_remote_date("/c/IMG_A.MOV", t + 86_400, DateSource::VideoHeader).unwrap();
        db.set_remote_date("/c/IMG_B.MOV", t + 86_400, DateSource::VideoHeader).unwrap();
        assert_eq!(db.pair_remote(Some(&["/c/IMG_A.HEIC".to_string()])).unwrap(), 0);
        assert_eq!(pair_of(&db, "/c/IMG_A.MOV"), (None, None));
        assert_eq!(pair_of(&db, "/c/IMG_B.MOV"), inferred("/c/IMG_B.HEIC"));
        assert_eq!(db.pair_remote(Some(&[])).unwrap(), 0);
        assert_eq!(pair_of(&db, "/c/IMG_B.MOV"), inferred("/c/IMG_B.HEIC"));

        // Back in step: the scoped pass pairs A again; the full pass then clears B.
        db.set_remote_date("/c/IMG_A.MOV", t, DateSource::VideoHeader).unwrap();
        assert_eq!(db.pair_remote(Some(&["/c/IMG_A.MOV".to_string()])).unwrap(), 1);
        assert_eq!(pair_of(&db, "/c/IMG_A.MOV"), inferred("/c/IMG_A.HEIC"));
        assert_eq!(db.pair_remote(None).unwrap(), 1);
        assert_eq!(pair_of(&db, "/c/IMG_B.MOV"), (None, None));
    }

    #[test]
    fn explicit_pairs_survive_and_block_inference() {
        let mut db = Db::open_in_memory().unwrap();
        let t = 1_700_000_000;
        add(&db, "/t/Camera/IMG_1.HEIC", MediaKind::Photo, t, DateSource::Exif);
        add(&db, "/t/Camera/IMG_1.MOV", MediaKind::Video, t, DateSource::VideoHeader);
        add(&db, "/r/Cam/IMG_1.MOV", MediaKind::Video, t, DateSource::Device);
        db.set_explicit_pair("/r/Cam/IMG_1.MOV", "/t/Camera/IMG_1.HEIC").unwrap();
        // The still already has its video, so the Takeout namesake stays a separate tile.
        assert_eq!(db.pair_remote(None).unwrap(), 0);
        assert_eq!(pair_of(&db, "/r/Cam/IMG_1.MOV"), (Some("/t/Camera/IMG_1.HEIC".into()), Some("explicit".into())));
        assert_eq!(pair_of(&db, "/t/Camera/IMG_1.MOV"), (None, None));
        // Not a video, or no such still: nothing recorded.
        db.set_explicit_pair("/t/Camera/IMG_1.HEIC", "/t/Camera/IMG_1.HEIC").unwrap();
        db.set_explicit_pair("/t/Camera/IMG_1.MOV", "/gone.HEIC").unwrap();
        assert_eq!(pair_of(&db, "/t/Camera/IMG_1.HEIC"), (None, None));
        assert_eq!(pair_of(&db, "/t/Camera/IMG_1.MOV"), (None, None));
        // Still deleted outside the app: the next pass releases the video.
        db.conn.execute("DELETE FROM remote_items WHERE path='/t/Camera/IMG_1.HEIC'", []).unwrap();
        db.pair_remote(None).unwrap();
        assert_eq!(pair_of(&db, "/r/Cam/IMG_1.MOV"), (None, None));
    }

    #[test]
    fn explicit_pair_releases_inferred_on_same_still() {
        let mut db = Db::open_in_memory().unwrap();
        let t = 1_700_000_000;
        add(&db, "/t/Camera/IMG_1.HEIC", MediaKind::Photo, t, DateSource::Exif);
        add(&db, "/t/Camera/IMG_1.MOV", MediaKind::Video, t, DateSource::VideoHeader);
        add(&db, "/r/Cam/IMG_1.MOV", MediaKind::Video, t, DateSource::Device);
        assert_eq!(db.pair_remote(None).unwrap(), 1);
        assert_eq!(db.paired_videos("/t/Camera/IMG_1.HEIC").unwrap(), ["/t/Camera/IMG_1.MOV"]);
        db.set_explicit_pair("/r/Cam/IMG_1.MOV", "/t/Camera/IMG_1.HEIC").unwrap();
        assert_eq!(pair_of(&db, "/t/Camera/IMG_1.MOV"), (None, None));
        assert_eq!(db.paired_videos("/t/Camera/IMG_1.HEIC").unwrap(), ["/r/Cam/IMG_1.MOV"]);
    }

    #[test]
    fn media_info_and_motion_probe_queue() {
        let db = Db::open_in_memory().unwrap();
        for (p, k) in [
            ("/c/PXL_1.MP.jpg", MediaKind::Photo),
            ("/c/MVIMG_2.jpg", MediaKind::Photo),
            ("/c/MVIMGX.jpg", MediaKind::Photo),
            ("/c/IMG_3.jpg", MediaKind::Photo),
            ("/c/MVIMG_4.mp4", MediaKind::Video),
        ] {
            db.upsert_remote(p, crate::naming::file_name(p), 10, Some(1), None, k, "scan", 1).unwrap();
        }
        let names = |db: &Db, n| db.needs_motion_probe(n).unwrap().into_iter().map(|r| r.name).collect::<Vec<_>>();
        let mut all = names(&db, 10);
        all.sort();
        assert_eq!(all, ["MVIMG_2.jpg", "PXL_1.MP.jpg"]);
        assert_eq!(names(&db, 1).len(), 1);
        db.set_remote_media_info("/c/PXL_1.MP.jpg", None, Some(-1)).unwrap();
        assert_eq!(names(&db, 10), ["MVIMG_2.jpg"]);
        db.set_remote_media_info("/c/MVIMG_4.mp4", Some(2900), None).unwrap();
        db.set_remote_media_info("/c/MVIMG_4.mp4", None, None).unwrap();
        let v = db.remote("/c/MVIMG_4.mp4").unwrap().unwrap();
        assert_eq!((v.duration_ms, v.motion_offset), (Some(2900), None));
    }

    #[test]
    fn failed_date_reads_are_retried_a_few_times_then_skipped() {
        let db = Db::open_in_memory().unwrap();
        db.upsert_remote("/a.jpg", "a.jpg", 1, Some(9), None, MediaKind::Photo, "scan", 1).unwrap();
        db.upsert_remote("/b.jpg", "b.jpg", 1, Some(1), None, MediaKind::Photo, "scan", 1).unwrap();
        db.date_read_failed("/a.jpg").unwrap();
        // Untried rows come first, so one failing file cannot block the rest.
        let names: Vec<_> = db.needs_date(10).unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["b.jpg", "a.jpg"]);
        db.date_read_failed("/a.jpg").unwrap();
        db.date_read_failed("/a.jpg").unwrap();
        let names: Vec<_> = db.needs_date(10).unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["b.jpg"]);
        // A new scan gives it another chance.
        db.upsert_remote("/a.jpg", "a.jpg", 1, Some(9), None, MediaKind::Photo, "scan", 2).unwrap();
        assert_eq!(db.needs_date(10).unwrap().len(), 2);
    }
}
