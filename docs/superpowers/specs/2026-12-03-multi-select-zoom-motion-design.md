# Multi-select, pinch-zoom and motion playback — design

Builds on `2026-12-01-pikpak-photos-design.md`. Same anti-goals apply.

## Why
The app replaces Google Photos. Three everyday gallery behaviours are missing:
- Acting on many items at once. Today: "Free up space" (everything) or one item at a time in the viewer.
- Zooming into a photo.
- Seeing Live Photos (iOS) and Motion Photos (Android) move. Free up space moves most of the library
  into PikPak-only state, so motion must work for PikPak items, not only phone items. Otherwise
  freeing space silently strips motion, and Takeout Live Photos keep showing as two tiles
  (still + video).

## Goals
1. **Multi-select** in the timeline, both apps, with four batch actions:
   Remove from device, Delete from PikPak, Save to device, Share.
2. **Pinch-zoom** in the viewer, both apps.
3. **Motion playback** for Live Photos and Motion Photos, wherever the item lives (phone, PikPak, or
   both), including items uploaded by another phone, after reinstall, and Google Takeout pairs.

## Non-goals
- "Delete everywhere" (PikPak and phone in one action). User decided: two separate actions.
- Editing, albums, sharing links, search (still v1 non-goals).
- Motion for Samsung files that carry the video only in the SEF trailer and no Google XMP.
  (Recent Samsung firmware writes Google-compatible XMP; those work.)
- Zooming videos.

## Anti-goals (would be failure even if it works)
- Removing a phone item that isn't verified in PikPak right now (size match). Batch removal goes
  through `verify_for_delete` exactly like the existing paths.
- Hiding a real video clip because it was mistaken for a Live Photo's motion.
- Deleting a PikPak still without its paired motion video, leaving an orphan `.MOV` that then shows
  up as a stray video tile.
- Downloading large files without the user asking (motion videos are small and are the only
  automatic fetch).

## Decided by the user
- Motion works for PikPak-only items too (not phone-only).
- Motion **plays once when the item is opened** in the viewer (Google Photos style). Press-and-hold
  replays. Viewer has a Motion on/off toggle (persisted setting, default on).
- Batch actions: exactly the four above. No "Delete everywhere".
- Approach A below (core owns pairing and motion extraction). User delegated this choice.

## Approaches considered
- **A. Core does pairing and motion; apps only play (chosen).** Pairing computed at scan and stored
  in SQLite; motion offsets recorded and shared through the sidecar index; one core call hands the
  app a ready local `.mp4`. One implementation, tested in Rust, both apps identical. Cost: a schema
  migration and pairing tests.
- **B. Pair at timeline query time in SQL.** No schema change, but stem matching (`IMG_1 (2)`) is
  awkward in SQL and re-runs on every page over a large Takeout. Rejected.
- **C. Each app pairs and parses Motion Photos itself.** Logic in Swift and Kotlin, and the core
  still needs pairing to hide tiles and delete pairs together: three copies. Rejected.

---

## 1. Motion: core

### 1.1 Data model (migration, same pattern as `companion_of`)
`remote_items` gets two nullable columns:
- `paired_to TEXT` — set on a **video** row: path of the still it belongs to. Index it.
- `motion_offset INTEGER` — set on a **photo** row that embeds a video: byte offset where the MP4
  starts. `-1` means "checked, no motion" so the file is not probed again.

### 1.2 Pairing (Live Photo pairs: still + separate video)
Two sources, explicit first:

**Explicit pairs (known facts).** When a Live Photo's video is uploaded by this app, the phone knows
for certain which still it belongs to (`local_assets.companion_of`). On verify, set the video row's
`paired_to` to the still's `remote_path`. This holds even when the still was *matched* to an
existing PikPak file in another folder (e.g. Takeout `/…/Camera/IMG_1.HEIC` while the `.MOV` went to
`/<root>/<album>/IMG_1.MOV`), and when name-clash suffixes broke the stem (`IMG_1 (2) (2).MOV`).
Explicit pairs are published in the sidecar (1.4) so a reinstall or second phone gets them too.

**Inferred pairs (name + time).** For video rows with no explicit pair, run after each `scan_remote`
completes and again after `enrich_dates` resolves dates. Recompute inferred `paired_to` from scratch
each time (explicit pairs are never overwritten by inference), so adds/removes/renames stay correct.

An inferred pair needs **both** a name match and a time match, so a real clip is never hidden by a
name coincidence (iPhone `IMG_xxxx` numbers wrap after 9999; a flat multi-year Takeout folder will
repeat names). Until both dates are resolved, nothing is paired and both tiles show; that's the safe
default.

A video V pairs with still S when all hold:
- same parent folder;
- same stem, case-insensitive (stem = name without the last extension). This covers
  `IMG_1.HEIC`+`IMG_1.MOV`, Takeout `IMG_1.HEIC`+`IMG_1.MP4`, and this app's
  `IMG_1 (2).HEIC`+`IMG_1 (2).MOV`;
- S extension in {heic, heif, jpg, jpeg}; V extension in {mov, mp4};
- V size ≤ 10 MB (Live Photo motion is ~3 s; protects real clips);
- both have a resolved capture time that is **not** low-confidence (sidecar, filename, EXIF or
  `mvhd`; never WebDAV mtime), and the two times differ by ≤ 3 s;
- if the video's `mvhd` duration is known, it is ≤ 5 s (read during the same ranged `mvhd` read
  used for dates);
- if several stills share the stem (e.g. `IMG_1.HEIC` and `IMG_1.JPG`), pair with HEIC/HEIF first,
  then JPEG; only one still gets the video.

The existing `local_assets`-based hiding in the timeline stays as a fallback.

**Builder must check real data first:** inspect the user's Takeout folder in PikPak for how
Live/Motion photos are named (e.g. `PXL_…MP.jpg`, any `.MP` files without a media extension,
`-edited` variants) and extend the stem rule if needed (e.g. strip a trailing `.MP` from the stem).
Do not widen it beyond what the data shows.

### 1.3 Motion Photos (one file, video embedded)
Detection, in a new `core/src/motion.rs`, from the file head (first 64 KB is enough for XMP):
- Google Motion Photo XMP: `Container:Directory` item with semantic `MotionPhoto` and `Item:Length`
  → offset = file size − length.
- Legacy `GCamera:MicroVideo`/`MicroVideoOffset` → offset = file size − MicroVideoOffset.
- Sanity check: the bytes at the offset start an MP4 box (`ftyp` at offset+4). Otherwise no motion.

When detection runs (no extra downloads):
- **PikPak photos:** whenever the core reads the head anyway (EXIF date enrichment), and whenever the
  full file is downloaded for the viewer. Names with an obvious hint (`.MP.jpg`, `MVIMG_`) are also
  probed by a ranged head read during enrichment so the timeline icon shows before first view.
- **Phone photos (Android):** probed from the open file descriptor when the viewer opens the photo.
- Result stored in `motion_offset` (or `-1`).

### 1.4 Sidecar index
`IndexEntry` gains two optional fields:
- `mo: Option<i64>` — motion offset on a photo entry (`-1` = none);
- `pt: Option<String>` — on a video entry: path of the still it belongs to (explicit pairs only,
  1.2).

Written by `push_index`, merged by `merge_index_entry` only while size matches (same rule as dates).
`pt` is merged only if the still path exists in `remote_items`; explicit pairs win over inferred
ones. `VERSION` stays 1: the fields are optional, and older builds ignore unknown fields (serde
default). Inferred pairs are not stored; they are recomputed from listings and dates.

To make explicit pairs reach the sidecar for videos this phone uploaded *before* this feature,
backfill `paired_to` from `local_assets.companion_of` during the migration.

### 1.5 Engine API (UniFFI)
- `TimelineItem.motion: bool` — true when:
  local row has a companion (iOS Live Photo), or the linked/remote row has `motion_offset >= 0`, or
  a video row has `paired_to` = this path.
- `motion_video(key: String) -> Option<String>` — local path of a cached `.mp4` for a PikPak item:
  - pair → download the paired video;
  - embedded → if the full original is already cached, slice it; else ranged GET from
    `motion_offset` to end.
  Cache under the app cache dir keyed by `sha1(path|size)`; small, evict with the view cache.
- `motion_video_fd(local_id: String, fd: i32) -> Option<String>` — Android phone item: probe the
  head, record the result, write the embedded MP4 to cache. Same fd handoff as `execute_upload_fd`.
- `remote_original(path) -> String` — the viewer's full-file download moves into the core (today
  each app keeps its own `caches/view/<sha1>` copy). Lets 1.3 probe the file it already has and
  lets `motion_video` slice instead of re-fetching.

### 1.6 Timeline and delete
- Timeline query hides remote rows with `paired_to IS NOT NULL` (in addition to the existing
  companion hiding).
- `delete_remote(paths)` also deletes every row whose `paired_to` is one of `paths` (extends the
  current `companion_remote_paths` behaviour). Validation-before-delete stays.
- If a pair's still is deleted outside the app, the next scan clears `paired_to` and the video shows
  as a normal tile. Acceptable.

## 2. Motion: apps

One behaviour on both apps:
- Opening a motion item in the viewer: show the still, fetch the motion video, play it **once**,
  muted, over the still; fade back to the still at the end.
- Press-and-hold replays (with sound off; no sound control).
- Toolbar **Motion on/off** toggle; when off, nothing auto-plays and nothing is fetched until a hold.
- Swiping away cancels the fetch and stops playback.
- Timeline thumbnail shows a small motion icon (where the video play icon sits).

Player per source:
- **iOS, Live Photo still on the phone:** `PHLivePhotoView`, `startPlayback(with: .full)` on open;
  its built-in long-press covers replay.
- **Everything else** (PikPak items on iOS, all items on Android): an overlay player on the cached
  `.mp4` from `motion_video` / `motion_video_fd` (`AVPlayerLayer` on iOS, ExoPlayer on Android).
  Not `PHLivePhotoView` for PikPak pairs: it requires Apple's pairing identifiers, which Takeout
  files often lack.

## 3. Pinch-zoom

- Photos only (including a Live Photo's still); videos unchanged.
- Pinch up to 5×; double-tap toggles between fit and 2.5× at the tapped point.
- While zoomed (scale > 1), horizontal swipe pans the image instead of changing page; at an edge
  it does not hand off to paging (simple and predictable). Reset zoom when the page changes.
- Load the full-resolution image when zoomed past ~1.5× if only the 2400 px version is shown.
- **iOS:** `UIScrollView` wrapped in `UIViewRepresentable` inside the existing `TabView` page;
  disable the pager's scroll while zoomed.
- **Android:** Telephoto `zoomable-image-coil3` (Coil 3 is already used) inside the existing
  `HorizontalPager`; disable `userScrollEnabled` while zoomed.
- Pinch zoom and the motion press-and-hold coexist: hold = replay only when not zoomed.

## 4. Multi-select

### 4.1 Gestures (same on both apps)
- Long-press a tile enters selection mode with that tile selected.
- Tap toggles a tile while in selection mode (tap no longer opens the viewer).
- Long-press then drag selects a range (from the first tile to the one under the finger, in
  timeline order); the grid auto-scrolls near the top/bottom edge.
- Each day header shows a select-all circle in selection mode; tap toggles the whole day.
  "Whole day" means the items loaded so far for that day (pages load in order, so a day is
  complete unless it is the last loaded day — load the next page before toggling that one).
- Top bar: "N selected" and ✕. Back/✕ clears the selection.
- Selection is held by key (`l:` / `r:`); survives timeline reloads; keys that disappear drop out.
- Selected tiles: checkmark overlay and slight inset, like Google Photos.

### 4.2 Actions (bottom bar)
Each button shows the count it applies to, computed from the selection; disabled at 0. Items
that don't qualify are skipped, and the result message says how many and why.

| Action | Applies to | Flow |
|---|---|---|
| Remove from device | `localId != nil` and badge Backed up | `verify_for_delete(ids)` → system delete confirm for the verified ids (iOS `PhotoLibrary.delete`, Android `createDeleteRequest`) → `confirm_deleted_locally`. Chunks of 500 like `freeUpSpace`. Report "Removed X; Y no longer in PikPak, will back up again". |
| Delete from PikPak | `remotePath != nil` (Backed up or In PikPak only) | App confirm dialog stating count and how many are the **only copy** (no `localId`). Then `delete_remote(paths)`; pairs go with their still (1.6). |
| Save to device | badge In PikPak only | Download each original (`remote_original`), then write to the library (below). Progress with cancel. |
| Share | everything | Phone items: share their originals directly. PikPak items: download first (progress, cancel). Above 500 MB total, ask before downloading. Live/Motion: share the still (embedded Motion Photos are shared byte for byte, so motion is kept). |

**Save to device details**
- Keep the original file name so the existing name+size match marks the saved copy as backed up
  (both apps enumerate the whole library, so the item turns from "In PikPak only" to "Backed up"
  after the next device sync; trigger one after saving).
- **iOS:** `PHAssetCreationRequest` with `.photo` resource and `originalFilename` set. For a pair,
  add the video as `.pairedVideo`; if iOS rejects the pair (no matching identifiers), retry as
  still only and say so ("saved without motion"). Do not save the video as a separate clip.
  Needs read-write photo access, which the app already has for backup.
- **Android:** `MediaStore` insert into `Pictures/PikPak Photos` (`RELATIVE_PATH`), `IS_PENDING`
  while writing, original `DISPLAY_NAME`. Embedded Motion Photos are byte for byte, so motion is
  kept. For a pair, save the still only (Android has no paired format).

**Share details**
- iOS: `UIActivityViewController` with file URLs (phone items via `PhotoLibrary.export`).
- Android: `ACTION_SEND` / `ACTION_SEND_MULTIPLE`; phone items by their MediaStore URIs; downloaded
  PikPak files through a new `FileProvider` (manifest entry + cache path).

### 4.3 Viewer
The viewer's single-item actions keep working and gain Save to device and Share for the current
item, reusing the same code as the batch actions (selection of one).

## 5. Testing
- Rust: pairing rules (positive cases above, size cap, time window, unresolved or low-confidence
  dates do not pair, same name years apart does not pair, multi-still precedence, different
  folders, `(2)` suffix, re-pair after rename/delete), explicit pairs (matched still in another
  folder, `(2) (2)` stem, sidecar `pt` round-trip on a fresh database, migration backfill,
  explicit beats inferred), XMP parsing (Container + MicroVideo, bad offsets),
  `motion_video` slicing from cache vs ranged read against the devserver, sidecar `mo`
  round-trip and old-file compatibility, timeline hiding and `motion` flag, `delete_remote`
  pulling paired videos, migration of an old database.
- Platforms: manual checklist per app — select/drag/day select, each action with mixed selections,
  zoom vs paging, motion on phone item, PikPak pair, PikPak Motion Photo, Takeout pair, toggle off.

## Left to the builder
- Exact UI styling, icons, animation timing, toast wording.
- Cache eviction policy for `remote_original` / motion files.
- Whether enrichment probes motion in the same pass as dates or a separate queue (must not slow
  date resolution noticeably).
- Concurrency limits for batch downloads (Save/Share).
