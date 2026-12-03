# PikPak Photos — design

## Why
User dropped Google Photos (cost) and moved to PikPak. Needs a Google-Photos-style phone app that
backs up the camera roll to PikPak over WebDAV, frees device space, and shows one timeline of
device + PikPak media — including a Google Takeout already uploaded to PikPak.

## Goals
- Back up photos/videos from multiple device folders (Android folders / iOS albums) to
  `/<root>/<folder>/` on PikPak. `<root>` user-named, default `PikPak Photos`, never `/`.
- Daily backup at a user-set time (Android WorkManager one-time work re-queued each day; iOS BGProcessingTask, best effort). Battery limit is ignored when "only while charging" is on.
- Free up space: delete from device every item that is verified present on PikPak.
- Optional delete from PikPak too (explicit user action).
- Timeline (by capture date) merging device items and PikPak items, incl. Takeout / any user-picked
  PikPak folders. Badge on every item: backed up / not backed up / uploading / cloud-only.
- Native UI: SwiftUI (iOS), Jetpack Compose (Android). Shared core in Rust via UniFFI.

## Non-goals (v1)
Editing, albums/sharing, face/object search, client-side encryption, multi-account.

## Anti-goals
- Never delete a device item that is not confirmed on PikPak (size match).
- Never write outside `<root>` except an explicit "delete from PikPak" by the user.
- Never store credentials in plain files (Keychain / Android Keystore-backed storage).

## Constraints found
- PikPak WebDAV only exposes name/size/mtime/etag. mtime = upload time (Takeout shows upload day).
  No thumbnails, no EXIF. Mime from server can be wrong (`.jpg` reported `image/png`).
- Takeout layout varies per user (this user: flat in `Camera`, no JSON sidecars). Support sidecars
  when present (`*.json`, `*.supplemental-metadata.json`) but do not rely on them.
- Large videos (2 GB seen). WebDAV PUT not resumable. iOS kills in-process work quickly in
  background → iOS large uploads go through background `URLSession`.
- HEIC decode not available in pure Rust → thumbnails rendered by platform.
- Every device delete batch shows a system confirm (iOS PhotoKit, Android 11+ `createDeleteRequest`).

## Architecture
```
SwiftUI app ─┐                         ┌─ PikPak WebDAV (HTTPS, Basic auth)
             ├─ UniFFI ─ pikpak_core ──┤
Compose app ─┘   (Rust)                └─ SQLite (bundled) local index
```
Rust core (`core/`) owns: WebDAV client (reqwest + rustls), SQLite index, backup planner
(folder mapping, name-collision `name (2).ext`), upload state machine + post-PUT PROPFIND
verification, remote scanner, capture-date resolution, remote metadata sidecar, cleanup candidate
selection, schedule policy evaluation, timeline queries.

Platform owns: enumerating device media (PhotoKit / MediaStore), exporting an asset to a temp file,
rendering thumbnails (ImageIO/AVAssetImageGenerator, ImageDecoder/MediaMetadataRetriever),
system delete, credential storage, background scheduling, background large-file PUT on iOS.

### Upload ticket flow
`engine.next_upload_batch()` → `UploadTicket{id, url, headers, local_id, remote_path}`. Platform
exports file then either calls `engine.execute_upload(ticket, file_path)` (Rust PUT, streaming) or
runs the PUT itself (iOS background URLSession) and calls `engine.complete_upload(id, status)`.
Both end in PROPFIND verify; only size match ⇒ state `Verified`.

### Capture-date chain (remote items)
1. Takeout sidecar JSON `photoTakenTime` (if sibling json exists).
2. EXIF DateTimeOriginal from ranged read of file head (JPEG/HEIC/PNG eXIf).
3. MP4/MOV `mvhd` creation time by walking top-level boxes with ranged reads.
4. Filename patterns: `IMG_20251024_212955`, `20260205_145008`, `PXL_…`, epoch-ms `_1651153831320`,
   `Screenshot_2024-01-01-…`, `WhatsApp Image 2024-01-01 at …`.
5. WebDAV mtime, flagged low confidence.

### Remote sidecar (survives reinstall / new phone)
`/<root>/.pikpak-photos/index/<device_id>.json` — entries written by this device (backup + scan
metadata: path, size, taken_at, date_source, kind, thumb key).
`/<root>/.pikpak-photos/thumbs/<sha1(path)>.jpg` — 256px thumbnails.
On start: read all index files and merge into local SQLite.

### "Backed up" identity
Device item counts as backed up when (a) this app uploaded and verified it, or (b) a scanned
PikPak item has exact same file name and byte size (Takeout match). Both get the backed-up badge,
are skipped by backup, and are eligible for Free up space. (Our call: avoids re-uploading the
Takeout; exact name+size is a strong match.)

## Data model (SQLite)
- `backup_folders(id, local_folder_id, local_name, remote_name, enabled)`
- `local_assets(local_id PK, folder_id, name, size, mime, kind, taken_at, modified_at, state,
  remote_path, error, updated_at)` — state: pending|uploading|uploaded|verified|failed|deleted_local
- `remote_items(path PK, size, mtime, etag, kind, taken_at, date_source, thumb_key, origin
  backup|scan, local_id)`
- `scan_roots(path PK, enabled, last_scan)`
- `settings(key PK, value)`

## Decided by user
Both platforms; timeline incl. cloud items; Takeout shown; layout `/<root>/<folder>/`;
free-up-space = all verified; badges on gallery.

## Builder calls (ours)
UniFFI proc-macros; tokio runtime inside core; reqwest+rustls; rusqlite bundled; collision suffix
`(n)`; thumbnails 256px JPEG q80; scan is recursive PROPFIND Depth:1; enrichment queue prioritised
by what the timeline is showing.
