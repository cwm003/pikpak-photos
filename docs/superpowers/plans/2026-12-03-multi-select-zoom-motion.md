# Multi-select, Pinch-zoom and Motion Playback Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Timeline multi-select with four batch actions, pinch-zoom in the viewer, and Live/Motion Photo playback for phone and PikPak items, on iOS and Android.

**Architecture:** The Rust core owns pairing (still ↔ video), Motion Photo detection, the sidecar fields, and returns ready-to-play local `.mp4` files. Apps add a selection model, zoomable photo pages, a motion overlay player, and save/share plumbing. Core tasks come first (1–6), then iOS (7–10), then Android (11–14).

**Tech Stack:** Rust (rusqlite, reqwest, UniFFI 0.33), SwiftUI + PhotoKit + AVFoundation (iOS 17), Jetpack Compose + Media3 + Coil 3 + Telephoto (Android, minSdk 30).

**Spec:** `docs/superpowers/specs/2026-12-03-multi-select-zoom-motion-design.md` (read it; it builds on `2026-12-01-pikpak-photos-design.md`).

## Global Constraints

- Work on branch `feat/multi-select-zoom-motion` (create from `main` before Task 1).
- Never remove a phone item unless `verify_for_delete` returned its id in the same action.
- Never write outside `/<root>` in PikPak; `delete_remote` stays the only path that deletes, and it validates every path before deleting any.
- Live pair video size cap: **10 MB** (`10 * 1024 * 1024` bytes). Duration cap when known: **5 s** (5000 ms).
- Time match for inferred pairs: **|Δ| ≤ 3 s**, strictly (as approved). `from_exif` already applies `OffsetTimeOriginal` when present (iPhone HEICs carry it); an offset-less JPEG read in a different DST period simply won't pair and keeps two tiles, which is the safe outcome.
- Pairing must not run a whole-library pass per upload or per enrichment batch (see Task 3).
- Low-confidence dates (`DateSource::ModifiedTime`, `"mtime"`) and unresolved dates never pair.
- Still extensions for pairing: `heic, heif, jpg, jpeg` (precedence in that order: HEIC/HEIF first, then JPEG). Video extensions: `mov, mp4`.
- Motion Photo detection reads the first `HEAD_BYTES` (256 KiB, existing constant). `motion_offset = -1` means "checked, none".
- Sidecar `VERSION` stays `1`; new fields are optional with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
- Zoom: max **5×**, double-tap toggles fit ↔ **2.5×** at the tapped point; paging disabled while scale > 1; zoom resets on page change; photos only.
- Motion: plays **once** on open, muted, fades back to the still; press-and-hold replays (only when not zoomed); toolbar Motion on/off persisted as `Settings.motion_autoplay` (default `true`); when off, nothing is fetched until a hold.
- Share asks before downloading more than **500 MB** (`500 * 1024 * 1024`) of PikPak files.
- Android saves go to `Pictures/PikPak Photos` (`RELATIVE_PATH`), original `DISPLAY_NAME`.
- Caches: `<cache_dir>/view` capped at **1 GiB**, `<cache_dir>/motion` capped at **200 MiB**; prune oldest-modified files after each write.

## Review Focus

1. **Takeout folder with a same-named clip from another year** (`IMG_1234.HEIC` 2019 + `IMG_1234.MOV` 2023, 4 MB): the clip must stay visible and survive "Delete from PikPak" on the photo. → Task 3 test `inferred_pair_rejects_far_times`, Task 4 test `delete_remote_keeps_unpaired_namesake`.
2. **Matched still in another folder** (phone Live Photo matched to Takeout `/Takeout/Camera/IMG_1.HEIC`, its `.MOV` uploaded to `/PikPak Photos/Cam/IMG_1.MOV`) viewed from a fresh install: one tile, motion plays, delete removes both. → Task 5 test `second_phone_gets_explicit_pair`.
3. **Mixed selection** (backed-up + phone-only + PikPak-only + uploading): every button counts only eligible items; Remove never touches the phone-only or uploading items. → Task 7 / Task 11 selection unit tests `counts_mixed_selection`.
4. **Day select on the last loaded day** when more pages exist: must load the rest of the day before toggling. → selection tests `day_incomplete_when_last_loaded_and_not_end`.
5. **Motion Photo with a bogus XMP offset** (offset past EOF or not pointing at `ftyp`): no motion, no crash, `motion_offset = -1`. → Task 2 test `rejects_offset_not_at_ftyp`, Task 6 test `motion_video_none_for_bad_offset`.

---

## Core

### Task 1: Schema, types and settings

**Files:**
- Modify: `core/src/db.rs` (schema, `init` migration, `RemoteRow`, `REMOTE_COLS`, `remote_from_row`, `load_settings`/`save_settings`)
- Modify: `core/src/types.rs` (`Settings`, `TimelineItem`)
- Modify: `core/src/engine.rs` (`Engine` gets `cache_dir`)
- Test: `core/src/db.rs` `#[cfg(test)]` module

**Interfaces:**
- Produces:
  - `remote_items` columns: `paired_to TEXT`, `pair_src TEXT` (`'explicit'|'inferred'`), `motion_offset INTEGER`, `duration_ms INTEGER`; index `ri_paired ON remote_items(paired_to)`.
  - `local_assets.motion_offset INTEGER`.
  - `RemoteRow { …existing, paired_to: Option<String>, pair_src: Option<String>, motion_offset: Option<i64>, duration_ms: Option<u64> }`.
  - `Settings.motion_autoplay: bool` (default `true`, key `"motion_autoplay"`).
  - `TimelineItem.motion: bool` (filled in Task 4; set `false` here so it compiles).
  - `Engine::set_cache_dir(&self, path: String) -> Result<()>` (exported); default `<data_dir>/cache`. Private `fn cache_dir(&self) -> PathBuf`.
  - Index `la_remote_path ON local_assets(remote_path)`.
  - `Db::backfill_explicit_pairs(&mut self) -> Result<u64>`: sets `paired_to`/`pair_src='explicit'` on video rows whose path is the `remote_path` of a companion `local_assets` row (state in `verified, matched, deleted_local`) whose main row has a `remote_path` present in `remote_items`. Drive it from `local_assets WHERE companion_of IS NOT NULL` joined to the main row and to `remote_items` by primary key (no correlated subquery per remote row). Called from `init` **only when the columns were just added**; Task 3 reuses it inside the pairing pass.

- [ ] **Step 1: Write failing tests** in `db.rs` tests:
  - `upgrades_database_without_motion_columns`: create an old-schema DB (copy pattern of `upgrades_database_without_companion_column`, schema without the four new columns and without `local_assets.motion_offset`), insert main `L` (verified, `remote_path=/r/Cam/IMG_1.HEIC`), companion `L#live` (verified, `companion_of='L'`, `remote_path=/r/Cam/IMG_1.MOV`), and both `remote_items` rows; reopen with `Db::init`; assert `remote("/r/Cam/IMG_1.MOV").paired_to == Some("/r/Cam/IMG_1.HEIC")` and `pair_src == Some("explicit")`.
  - `settings_motion_autoplay_roundtrip`: default `true`; save `false`; load `false`.
- [ ] **Step 2: Run** `cargo test -p pikpak_core db::` — expect FAIL (unknown fields/columns).
- [ ] **Step 3: Implement** the columns (in `SCHEMA` for new DBs and `ALTER TABLE` guarded by `pragma_table_info` for old ones, same pattern as `companion_of`), the struct fields, settings, `TimelineItem.motion`, `cache_dir`, `backfill_explicit_pairs`. `upsert_remote` must also null `motion_offset`, `duration_ms`, `paired_to`, `pair_src` when size changes (extend the existing `CASE WHEN remote_items.size=excluded.size` block).
- [ ] **Step 4: Run** `cargo test -p pikpak_core` — expect all PASS (existing tests too).
- [ ] **Step 5: Commit** `feat(core): schema for motion pairs and offsets`

### Task 2: Motion Photo parser and mvhd duration

**Files:**
- Create: `core/src/motion.rs` (add `pub mod motion;` in `lib.rs`)
- Modify: `core/src/dates.rs` (`from_mp4` → `mp4_header`)
- Modify: `core/src/testutil.rs` (fixture)
- Test: unit tests in both files

**Interfaces:**
- Produces:
  - `pub fn embedded_video_offset(head: &[u8], file_size: u64) -> Option<u64>` — finds XMP text in `head` (search bytes; no full XMP parser). Rules: (a) a `Container:Directory` item whose `Item:Semantic` is `MotionPhoto` with `Item:Length="N"` → `file_size - N`; (b) else `GCamera:MicroVideoOffset="N"` (attribute or element form) → `file_size - N`. Return `None` if N is 0 or ≥ `file_size`.
  - `pub fn looks_like_mp4(bytes_at_offset: &[u8]) -> bool` — `bytes[4..8] == b"ftyp"`.
  - `pub fn has_motion_name_hint(name: &str) -> bool` — lowercase name ends with `.mp.jpg`, `.mp.jpeg` or starts with `mvimg_`.
  - `pub struct Mvhd { pub created: Option<i64>, pub duration_ms: Option<u64> }`
  - `pub async fn mp4_header<F, Fut>(file_size: u64, read: F) -> Result<Option<Mvhd>>` (same reader contract as today). Duration: v0 timescale at body `[12..16]`, duration `[16..20]`; v1 timescale `[20..24]`, duration `[24..32]`; `None` if timescale is 0. Keep `from_mp4` as a thin wrapper returning `created` so existing callers/tests compile.
  - `testutil::jpeg_with_motion(still_len: usize, video: &[u8], xmp_style: XmpStyle) -> Vec<u8>` with `enum XmpStyle { Container, MicroVideo }` — JPEG with an APP1 XMP segment, padding to `still_len`, then `video` appended.

- [ ] **Step 1: Write failing tests** in `motion.rs`:
  - `container_xmp_gives_offset`: file from `jpeg_with_motion(5000, &mp4, Container)`; `embedded_video_offset(&file[..min(len,256K)], len)` == `Some(len - mp4.len())`; `looks_like_mp4(&file[off..off+8])`.
  - `microvideo_xmp_gives_offset`: same with `MicroVideo`.
  - `no_xmp_is_none`: plain `jpeg_with_exif_date` → `None`.
  - `rejects_offset_not_at_ftyp`: XMP length pointing 10 bytes too far → offset computed but `looks_like_mp4` false.
  - `length_past_eof_is_none`: `Item:Length` > file size → `None`.
  - `name_hints`: `PXL_20230101_101010123.MP.jpg` true, `MVIMG_20190101_101010.jpg` true, `IMG_1.jpg` false.
  - in `dates.rs`: `mvhd_duration_v0`: build an mvhd with timescale 600, duration 1800 → `duration_ms == Some(3000)`.
- [ ] **Step 2: Run** `cargo test -p pikpak_core motion:: dates::` — expect FAIL.
- [ ] **Step 3: Implement** the functions above.
- [ ] **Step 4: Run** `cargo test -p pikpak_core` — PASS.
- [ ] **Step 5: Commit** `feat(core): detect embedded Motion Photo video and mp4 duration`

### Task 3: Pairing pass and enrichment of motion/duration

**Files:**
- Create: `core/src/pairing.rs` (pure rule; `pub mod pairing;`)
- Modify: `core/src/db.rs` (pair pass, setters, probe query)
- Modify: `core/src/engine.rs` (`resolve_date`, `enrich_dates`, `scan_remote`, `verify`)
- Modify: `core/src/naming.rs` (`stem`)
- Test: `pairing.rs` unit tests, `db.rs` tests, `core/tests/engine_flow.rs`

**Interfaces:**
- Consumes: Task 1 columns, Task 2 `mp4_header`, `embedded_video_offset`, `looks_like_mp4`, `has_motion_name_hint`.
- Produces:
  - `naming::stem(name: &str) -> &str` (text before the last `.`; whole name if none).
  - `pairing::times_match(a: i64, b: i64) -> bool` — `(a - b).abs() <= 3`.
  - `pairing::Candidate { path, name, kind, size, taken_at: Option<i64>, date_source: Option<DateSource>, duration_ms: Option<u64> }`
  - `pairing::infer(stills: &[Candidate], videos: &[Candidate]) -> Vec<(String /*video*/, String /*still*/)>`: group by `(naming::parent(path), stem.to_lowercase())`; video qualifies if ext in {mov, mp4}, size ≤ 10 MB, duration ≤ 5000 when known, date resolved and not `ModifiedTime`; still qualifies if ext in {heic, heif, jpg, jpeg}, date resolved and not `ModifiedTime`; for each group pick stills by precedence, each still gets at most one video (closest time), each video at most one still, only when `times_match`.
  - `Db::pair_remote(&mut self, scope: Option<&[String]>) -> Result<u64>` in one transaction. `scope = None` is the full pass; `Some(paths)` limits steps (1) and (3) to the groups `(parent, lowercase stem)` containing those paths. Steps: (1) clear `pair_src='inferred'` rows and any `paired_to` not present in `remote_items`; (2) `backfill_explicit_pairs` (full pass only); (3) load unpaired video candidates and stills not already targeted by any `paired_to`, call `pairing::infer`, write `pair_src='inferred'`. Returns videos paired by inference.
  - `Db::set_explicit_pair(&self, video_path: &str, still_path: &str) -> Result<()>` — single-row update, `pair_src='explicit'`.
  - `Db::set_remote_media_info(&self, path: &str, duration_ms: Option<u64>, motion_offset: Option<i64>) -> Result<()>` (COALESCE: only fills given values).
  - `Db::needs_motion_probe(&self, limit: u32) -> Result<Vec<RemoteRow>>`: photo rows, `motion_offset IS NULL`, name hint (do the hint filter in Rust after a `LIKE '%.mp.jp%' OR LIKE 'mvimg%'` prefilter, case-insensitive).
  - `resolve_date` returns `Resolved { ts: i64, src: DateSource, duration_ms: Option<u64>, motion_offset: Option<i64> }`: for photos where the head was read, probe `embedded_video_offset`, confirm with an 8-byte `get_range` + `looks_like_mp4`, else `-1`; for video headers use `mp4_header`.
  - `enrich_dates` also probes up to `limit` rows from `needs_motion_probe` (head range read), then calls `db.pair_remote(Some(&resolved_paths))` for just the rows it changed. `scan_remote` calls `pair_remote(None)` after `match_local_to_remote`.
  - `verify()` (upload verify): after a companion (`local.companion_of.is_some()`) verifies and its main row has a `remote_path`, call `set_explicit_pair(video, main.remote_path)` (no full pass).

- [ ] **Step 1: Write failing unit tests** in `pairing.rs`:
  - `pairs_same_stem_same_time` (`IMG_1.HEIC` + `IMG_1.MOV`, both Exif/Video at t and t+1 → paired).
  - `inferred_pair_rejects_far_times` (`IMG_1234.HEIC` 2019, `IMG_1234.MOV` 2023 → none).
  - `accepts_three_seconds` (Δ = 3 → paired); `rejects_four_seconds` (Δ = 4 → none); `rejects_whole_hour_offset` (Δ = 3600 → none).
  - db test `scoped_pass_only_touches_its_group`: two groups, scope one path → only that group's inferred pair is recomputed.
  - `rejects_mtime_dates`, `rejects_unresolved_dates`, `rejects_big_video` (10 MB + 1), `rejects_long_video` (duration 5001), `different_folders_do_not_pair`, `heic_wins_over_jpg`, `takeout_mp4_pairs` (`IMG_9.HEIC` + `IMG_9.MP4`), `suffix_stem_pairs` (`IMG_1 (2).HEIC` + `IMG_1 (2).MOV`).
- [ ] **Step 2: Write failing integration test** `takeout_live_pair_hidden_and_clip_kept` in `engine_flow.rs`: server has `/Takeout/Camera/IMG_9.HEIC` (`jpeg_with_exif_date("2021:05:01 10:00:00")`), `/Takeout/Camera/IMG_9.MP4` (`mp4_with_creation` same instant), `/Takeout/Camera/IMG_1234.HEIC` (2019 EXIF), `/Takeout/Camera/IMG_1234.MOV` (2023 mvhd); add scan root `/Takeout`; `scan_remote` then `enrich_dates(100)`; timeline names == `{IMG_9.HEIC, IMG_1234.HEIC, IMG_1234.MOV}`; before `enrich_dates` all four show.
- [ ] **Step 3: Run** `cargo test -p pikpak_core` — FAIL.
- [ ] **Step 4: Implement** per Interfaces (timeline hiding lands in Task 4; for this test add the `paired_to IS NULL` filter to the timeline's remote branch now).
- [ ] **Step 5: Run** `cargo test -p pikpak_core` — PASS, including existing `live_photo_pairs`.
- [ ] **Step 6: Commit** `feat(core): pair Live Photo stills and videos by explicit link or name+time`

### Task 4: Timeline motion flag and delete with paired videos

**Files:**
- Modify: `core/src/db.rs` (`timeline`, `companion_remote_paths` → `paired_videos`)
- Modify: `core/src/engine.rs` (`delete_remote`)
- Test: `core/tests/engine_flow.rs`

**Interfaces:**
- Produces:
  - `TimelineItem.motion` computed in SQL. Local branch: companion row with `state != 'deleted_local'` exists, OR `m.motion_offset >= 0`, OR the linked remote row (`r.path = m.remote_path`) has `motion_offset >= 0` or is the target of some `paired_to`. Remote branch: `motion_offset >= 0` OR target of some `paired_to`. Remote branch keeps excluding `paired_to IS NOT NULL` rows.
  - `Db::paired_videos(&self, still_path: &str) -> Result<Vec<String>>` = union of existing `companion_remote_paths` result and `SELECT path FROM remote_items WHERE paired_to=?1`.
  - `delete_remote` uses `paired_videos` in place of `companion_remote_paths`.

- [ ] **Step 1: Write failing tests** in `engine_flow.rs`:
  - extend `takeout_live_pair_hidden_and_clip_kept`: `IMG_9.HEIC` has `motion == true`, `IMG_1234.HEIC` `motion == false`.
  - `delete_remote_keeps_unpaired_namesake`: delete `/Takeout/Camera/IMG_1234.HEIC`; `IMG_1234.MOV` still on server; delete `/Takeout/Camera/IMG_9.HEIC`; `IMG_9.MP4` gone.
  - In `live_photo_pairs`: after the first upload round, the phone item has `motion == true`.
- [ ] **Step 2: Run** `cargo test -p pikpak_core --test engine_flow` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p pikpak_core` — PASS.
- [ ] **Step 5: Commit** `feat(core): motion flag in timeline; delete paired videos with their still`

### Task 5: Sidecar `mo` and `pt`

**Files:**
- Modify: `core/src/index.rs`, `core/src/db.rs` (`remote_rows_for_index`, `merge_index_entry`), `core/src/engine.rs` (`push_index`, `pull_index`)
- Test: `core/src/index.rs` tests, `core/tests/engine_flow.rs`

**Interfaces:**
- Produces:
  - `IndexEntry.mo: Option<i64>`, `IndexEntry.pt: Option<String>`.
  - `remote_rows_for_index` also includes rows with `motion_offset IS NOT NULL` or `pair_src='explicit'`. `push_index` writes `mo` and `pt` (only explicit pairs).
  - `merge_index_entry`: `motion_offset = COALESCE(motion_offset, ?mo)`; when `?pt` is not null and present in `remote_items` and the row's `pair_src` is null or `'inferred'`, set `paired_to=?pt, pair_src='explicit'`. Same `path` + `size` guard as today.
  - `pull_index` calls `pair_remote()` at the end.

- [ ] **Step 1: Write failing tests**:
  - `index.rs` `old_file_without_new_fields_parses` (JSON without `mo`/`pt` → `None`s) and `serializes_without_empty_fields` (no `"mo"`/`"pt"` keys when `None`).
  - `engine_flow.rs` `second_phone_gets_explicit_pair`: server already has `/Takeout/Camera/IMG_1.HEIC` (no EXIF date, so inference cannot pair); phone-1 has a Live Photo `L` (`IMG_1.HEIC`, same size as the Takeout file) + companion `L#live` (`IMG_1.MOV`); `scan_remote` (still matched), upload the companion (lands in `/PikPak Photos/Cam/IMG_1.MOV`), `push_index`. Fresh `Engine` "phone-2": configure, add scan root `/Takeout`, `scan_remote`, `pull_index`; timeline has one item `IMG_1.HEIC` with `motion == true`, no `IMG_1.MOV` tile; `delete_remote(["/Takeout/Camera/IMG_1.HEIC"])` removes both files.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p pikpak_core` — PASS.
- [ ] **Step 5: Commit** `feat(core): share motion offsets and explicit pairs through the sidecar index`

### Task 6: Engine API for originals and motion videos

**Files:**
- Create: `core/src/cache.rs` (`pub fn prune(dir: &Path, max_bytes: u64) -> std::io::Result<()>`, oldest mtime first)
- Modify: `core/src/engine.rs`
- Test: `core/tests/engine_flow.rs`, `cache.rs` unit test

**Interfaces:**
- Consumes: Tasks 1–5.
- Produces (all `#[uniffi::export]`):
  - `remote_original(&self, path: String) -> Result<String>` — `<cache_dir>/view/<sha1(path|size)>.<ext lowercase>`; download if missing; if a photo with `motion_offset IS NULL`, probe the file (head + 8 bytes at offset) and store; prune `view` to 1 GiB; return the path.
  - `motion_video(&self, path: String) -> Result<Option<String>>` — for a PikPak **still** path: (1) if `paired_videos(path)` non-empty, download the first to `<cache_dir>/motion/<sha1(vpath|size)>.<ext>`; (2) else if `motion_offset >= 0`, slice from the cached original when present, else `get_range(offset, size-offset)`, write `.mp4`; (3) if `motion_offset IS NULL` and photo, probe via ranged head read first, store result, then (2). Prune `motion` to 200 MiB. `None` when no motion.
  - `motion_video_fd(&self, local_id: String, fd: i32) -> Result<Option<String>>` (`#[cfg(unix)]`, same fd duplication as `execute_upload_fd`) — probe head, store `local_assets.motion_offset`, copy the embedded video to `<cache_dir>/motion/<sha1(local_id|size)>.mp4`.
  - `download_remote` stays unchanged (public API; no longer used by the viewers after Tasks 8 and 12).

- [ ] **Step 1: Write failing tests** in `engine_flow.rs`:
  - `motion_video_for_pair`: using the Task 3 Takeout fixture, `motion_video("/Takeout/Camera/IMG_9.HEIC")` returns a file whose bytes equal the server's `IMG_9.MP4`.
  - `motion_video_for_embedded`: server file `/PikPak Photos/Cam/PXL_20230101_101010123.MP.jpg` from `jpeg_with_motion(5000, &mp4, Container)`; `scan_remote`; `motion_video(...)` bytes == `mp4`; timeline item `motion == true` after `enrich_dates(10)` (name-hint probe).
  - `motion_video_none_for_bad_offset`: XMP length off by 10 → `None`, and `motion == false`.
  - `remote_original_caches_and_probes`: first call downloads (file exists, bytes equal), second call does not hit the server (delete server file between calls; still `Ok`).
  - `motion_video_fd_reads_local_file`: open the Motion Photo fixture file, pass `as_raw_fd()`; returns bytes == `mp4`.
  - `cache.rs` `prune_removes_oldest_first`.
  - `saved_copy_is_matched_not_reuploaded`: PikPak-only `/Takeout/Camera/IMG_7.HEIC` (enabled backup folder `lib`); device sync then reports `IMG_7.HEIC` with the same size in `lib` (as Save to device produces) → after `finish_local_sync` the timeline shows one item with `Badge::BackedUp`, and `next_upload_batch(10)` returns no ticket for it. (`finish_local_sync` already calls `match_local_to_remote`; this test pins that Save never causes a duplicate upload.)
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p pikpak_core` and `cargo clippy -p pikpak_core -- -D warnings` — PASS / clean.
- [ ] **Step 5: Commit** `feat(core): originals and motion video API`

---

## iOS

Build check used by every iOS task:
`scripts/build-ios.sh && cd ios && xcodegen && xcodebuild -project PikPakPhotos.xcodeproj -scheme PikPakPhotos -destination 'platform=iOS Simulator,name=iPhone 17' build` → `** BUILD SUCCEEDED **`.
Unit tests: `xcodebuild … -scheme PikPakPhotos test` (scheme gains the test target in Task 7) → `** TEST SUCCEEDED **`.

### Task 7: iOS selection model and multi-select UI with Remove / Delete

**Files:**
- Create: `ios/PikPakPhotos/UI/Selection.swift`, `ios/PikPakPhotosTests/SelectionTests.swift`
- Modify: `ios/project.yml` (add `PikPakPhotosTests` unit-test target, host `PikPakPhotos`; add it to the scheme's test action)
- Modify: `ios/PikPakPhotos/UI/TimelineView.swift`, `ios/PikPakPhotos/UI/AppModel.swift`, `ios/PikPakPhotos/Core/Core.swift` (call `setCacheDir` with the Caches directory + `/core`)

**Interfaces:**
- Consumes: `TimelineItem.motion` (regenerated bindings), `Engine.setCacheDir`, `verifyForDelete`, `deleteRemote`, `confirmDeletedLocally`.
- Produces:
  - `struct Selection { var keys: Set<String>; var anchor: Int?; var dragBase: Set<String> }` with
    `mutating func toggle(_ key: String)`, `mutating func beginDrag(at index: Int, items: [TimelineItem])`, `mutating func drag(to index: Int, items: [TimelineItem])` (keys = dragBase ∪ items[min…max]), `mutating func toggleDay(_ day: Date, items: [TimelineItem])` (all selected → remove all, else add all), `mutating func prune(to items: [TimelineItem])`.
  - `static func isDayComplete(_ day: Date, items: [TimelineItem], endReached: Bool) -> Bool` (false only when `day` is the day of the last loaded item and `!endReached`).
  - `struct SelectionCounts { removable: [String] /*localIds*/, deletable: [String] /*remote paths*/, onlyCopy: Int, phoneCopyStays: Int, savable: [TimelineItem], shareable: [TimelineItem] }` and `static func counts(_ selected: [TimelineItem]) -> SelectionCounts` with eligibility: removable `localId != nil && badge == .backedUp`; deletable `remotePath != nil && (badge == .backedUp || badge == .cloudOnly)`; onlyCopy = deletable with `localId == nil`; phoneCopyStays = deletable with `localId != nil` (these become `excluded`: never uploaded again); savable `badge == .cloudOnly`; shareable = all.
  - `AppModel.removeFromDevice(_ items: [TimelineItem]) async` (batch; replaces single-item version; chunks of 500; message "Removed X; Y no longer in PikPak, will back up again"), `AppModel.endReached` exposed for day completeness.
- [ ] **Step 1: Write failing tests** `SelectionTests`: `toggle_adds_and_removes`, `drag_selects_range_union_base`, `toggleDay_all_then_none`, `day_incomplete_when_last_loaded_and_not_end`, `counts_mixed_selection` (items: backedUp+local+remote, notBackedUp local, cloudOnly remote, uploading local → removable 1, deletable 2, onlyCopy 1, phoneCopyStays 1, savable 1, shareable 4), `prune_drops_missing_keys`.
- [ ] **Step 2: Run** unit tests — FAIL.
- [ ] **Step 3: Implement** `Selection.swift`, then the UI: long-press (0.4 s) on a tile enters selection; tap toggles; long-press-then-drag uses a `DragGesture` sequenced after the long press, maps the finger location to an index via cell frames (`GeometryReader` + preference key), auto-scrolls within 60 pt of the edges; day headers show a select-all circle in selection mode (if `!isDayComplete`, call `model.loadMore()` until complete, then toggle); top bar "N selected" + ✕; bottom bar with Remove from device (n), Delete from PikPak (n), Save (n), Share (n) — Save/Share buttons wired in Task 10, disabled until then. Delete confirm text: "Delete N items from PikPak?" + "K are the only copy." when K > 0 + "P stay on this phone and won't be backed up again." when P > 0 (`phoneCopyStays`).
- [ ] **Step 4: Run** unit tests + build check — PASS.
- [ ] **Step 5: Manual check** (Simulator with the devserver from README): select across two days by drag; Remove on a mixed selection shows one system prompt for only backed-up items.
- [ ] **Step 6: Commit** `feat(ios): timeline multi-select with remove and delete`

### Task 8: iOS viewer paging and pinch-zoom

**Files:**
- Create: `ios/PikPakPhotos/UI/ZoomableImage.swift`
- Modify: `ios/PikPakPhotos/UI/ViewerView.swift`

**Interfaces:**
- Consumes: `Engine.remoteOriginal(path:)`.
- Produces: `struct ZoomableImage: UIViewRepresentable { let image: UIImage; @Binding var isZoomed: Bool; var onLongPress: () -> Void }` — `UIScrollView` min 1 / max 5, double-tap toggles fit ↔ 2.5× at the tap point, `isZoomed = zoomScale > 1.01`, long press fires `onLongPress` only when not zoomed.
- [ ] **Step 1: Replace** the `TabView(.page)` pager with `ScrollView(.horizontal) { LazyHStack(spacing: 0) { … } }` + `.scrollTargetBehavior(.paging)` + `.scrollPosition(id:)` bound to `selection`, and `.scrollDisabled(isZoomed)`. Reset zoom when `selection` changes (key the page on `item.key`).
- [ ] **Step 2: Use** `ZoomableImage` for photos; load PikPak originals via `remoteOriginal` (delete the local SHA1 cache code). Request a 2400 px image first; when `isZoomed` becomes true and the item is on the phone, request full size (`PHImageManagerMaximumSize`).
- [ ] **Step 3: Build check** — PASS.
- [ ] **Step 4: Manual check:** pinch to 5× cap; double-tap toggles; swipe pans while zoomed and pages only at 1×; swiping resets zoom.
- [ ] **Step 5: Commit** `feat(ios): pinch-zoom in viewer`

### Task 9: iOS motion playback

**Files:**
- Create: `ios/PikPakPhotos/UI/MotionPlayer.swift`
- Modify: `ios/PikPakPhotos/UI/ViewerView.swift`, `ios/PikPakPhotos/UI/TimelineView.swift` (`MediaCell` icon)

**Interfaces:**
- Consumes: `TimelineItem.motion`, `Engine.motionVideo(path:)`, `Settings.motionAutoplay`, `AppModel.save(_:)`.
- Produces:
  - `struct LivePhotoPage: UIViewRepresentable` — `PHLivePhotoView`; loads via `PHImageManager.requestLivePhoto`; calls `startPlayback(with: .full)` once when the page becomes active and autoplay is on; muted.
  - `struct MotionOverlay: UIViewRepresentable` — `AVPlayerLayer` on a local file URL, `isMuted = true`, `play()` on `playToken` change, fade the layer out over 0.3 s at end.
- [ ] **Step 1: Implement** per source: phone item whose `PHAsset.mediaSubtypes` contains `.photoLive` → `LivePhotoPage`; any other `motion == true` item with `remotePath` → still (`ZoomableImage`) + `MotionOverlay` fed by `motionVideo(path:)` (fetched on page activation only when autoplay is on; on hold otherwise). Swiping away cancels the fetch `Task` and pauses. Hold (from `ZoomableImage.onLongPress`) replays.
- [ ] **Step 2: Add** toolbar button "Motion" on/off (`livephoto` / `livephoto.slash`) persisting `motionAutoplay`; timeline `MediaCell` shows `livephoto` icon top-trailing when `item.motion` and kind is photo.
- [ ] **Step 3: Build check** — PASS.
- [ ] **Step 4: Manual check:** phone Live Photo plays once; freed (PikPak-only) Live Photo plays once; Android Motion Photo in PikPak plays; toggle off → no auto-play, hold plays.
- [ ] **Step 5: Commit** `feat(ios): Live and Motion Photo playback`

### Task 10: iOS Save to device and Share

**Files:**
- Create: `ios/PikPakPhotos/UI/BatchTransfer.swift`
- Modify: `ios/PikPakPhotos/UI/TimelineView.swift` (enable Save/Share), `ios/PikPakPhotos/UI/ViewerView.swift` (Save + Share for current item), `ios/PikPakPhotos/Data/PhotoLibrary.swift`

**Interfaces:**
- Consumes: `remoteOriginal`, `motionVideo`, `SelectionCounts.savable/shareable`, `PhotoLibrary.export`.
- Produces:
  - `PhotoLibrary.save(still: URL, pairedVideo: URL?, originalFilename: String) async throws -> Bool` — `PHAssetCreationRequest` with `.photo` (+ `.pairedVideo`) and `PHAssetResourceCreationOptions.originalFilename`; if the paired save throws, retry still only and return `false` (saved without motion). Videos use `.video`.
  - `@MainActor final class BatchTransfer: ObservableObject { @Published var done: Int; @Published var total: Int; func cancel() }` running at most 3 downloads at once.
- [ ] **Step 1: Implement Save:** for each savable item `remoteOriginal`; for pairs also download the paired video via `motionVideo(path:)` (the paired branch returns the original `.MOV`); call `PhotoLibrary.save`; then `model.refreshAll()` (device sync makes them "Backed up"). Message: "Saved N" and, if any, "M saved without motion".
- [ ] **Step 2: Implement Share:** phone items via `PhotoLibrary.export`; PikPak items via `remoteOriginal`; if PikPak bytes to download > 500 MB, confirm first ("Download X GB to share?"); present `UIActivityViewController` with file URLs. Progress sheet with Cancel for both.
- [ ] **Step 3: Build check** — PASS.
- [ ] **Step 4: Manual check:** save a cloud-only Live Photo → appears in Photos as Live, timeline badge turns Backed up after sync; share 3 mixed items.
- [ ] **Step 5: Commit** `feat(ios): save to device and share for selections`

---

## Android

Build check used by every Android task: `cd android && ./gradlew -PrebuildCore assembleDebug` (first Android task) / `./gradlew assembleDebug` after → `BUILD SUCCESSFUL`. Unit tests: `./gradlew testDebugUnitTest` → `BUILD SUCCESSFUL`.

### Task 11: Android selection model and multi-select UI with Remove / Delete

**Files:**
- Create: `android/app/src/main/java/app/pikpakphotos/ui/Selection.kt`, `android/app/src/test/java/app/pikpakphotos/ui/SelectionTest.kt`
- Modify: `android/app/build.gradle.kts` (`testImplementation("junit:junit:4.13.2")`), `ui/TimelineScreen.kt`, `ui/AppViewModel.kt`, `ui/MainActivity.kt`, `core/Core.kt` (`setCacheDir(File(ctx.cacheDir, "core").absolutePath)`)

**Interfaces:**
- Consumes: same core calls as Task 7.
- Produces: Kotlin mirror of Task 7's model — `data class Selection(val keys: Set<String> = emptySet(), val anchor: Int? = null, val dragBase: Set<String> = emptySet())` with pure functions `toggle(key)`, `beginDrag(index, items)`, `dragTo(index, items)`, `toggleDay(day: LocalDate, items, zone)`, `prune(items)`; `fun isDayComplete(day: LocalDate, items: List<TimelineItem>, endReached: Boolean, zone: ZoneId): Boolean`; `data class SelectionCounts(val removable: List<String>, val deletable: List<String>, val onlyCopy: Int, val phoneCopyStays: Int, val savable: List<TimelineItem>, val shareable: List<TimelineItem>)` and `fun counts(selected: List<TimelineItem>): SelectionCounts` with the same eligibility rules. `AppViewModel.removeFromDevice` batch flow: `verifyForDelete` → one `MediaStore.createDeleteRequest` for verified URIs → `confirmDeleted`.
- [ ] **Step 1: Write failing tests** with the same names and cases as Task 7 Step 1 (`toggleAddsAndRemoves`, `dragSelectsRangeUnionBase`, `toggleDayAllThenNone`, `dayIncompleteWhenLastLoadedAndNotEnd`, `countsMixedSelection`, `pruneDropsMissingKeys`).
- [ ] **Step 2: Run** `./gradlew testDebugUnitTest` — FAIL.
- [ ] **Step 3: Implement** model, then UI: `Modifier.pointerInput` with `detectDragGesturesAfterLongPress` on the grid mapping positions to indices via `grid.layoutInfo.visibleItemsInfo`; auto-scroll when within 60 dp of edges; tap toggles in selection mode; header select-all circle (load more until `isDayComplete`); top app bar "N selected" + ✕; `BackHandler` clears; bottom bar with the four buttons (Save/Share disabled until Task 14). Delete dialog text as in Task 7.
- [ ] **Step 4: Run** unit tests + build check — PASS.
- [ ] **Step 5: Manual check** on emulator with devserver: same as Task 7 Step 5.
- [ ] **Step 6: Commit** `feat(android): timeline multi-select with remove and delete`

### Task 12: Android pinch-zoom

**Files:**
- Modify: `android/app/build.gradle.kts` (add `me.saket.telephoto:zoomable-image-coil3` — latest stable on Maven Central compatible with Coil 3.6; confirm its API names below at that version), `ui/ViewerScreen.kt`

**Interfaces:**
- Consumes: `Engine.remoteOriginal(path)`.
- Produces: `@Composable fun ZoomablePhoto(model: Any, onZoomChanged: (Boolean) -> Unit, onLongPress: () -> Unit)` using `ZoomableAsyncImage` with `rememberZoomableImageState(rememberZoomableState(zoomSpec = ZoomSpec(maxZoomFactor = 5f)))`, double-tap toggling 1× ↔ 2.5×, zoomed = `zoomFraction > 0.01`.
- [ ] **Step 1: Implement:** `HorizontalPager(userScrollEnabled = !zoomed)`; reset zoom on page change (state keyed on `items[page].key`); PikPak photos use `remoteOriginal` (delete local `sha1` cache code).
- [ ] **Step 2: Build check** — PASS.
- [ ] **Step 3: Manual check:** same as Task 8 Step 4.
- [ ] **Step 4: Commit** `feat(android): pinch-zoom in viewer`

### Task 13: Android motion playback

**Files:**
- Create: `android/app/src/main/java/app/pikpakphotos/ui/MotionOverlay.kt`
- Modify: `ui/ViewerScreen.kt`, `ui/TimelineScreen.kt` (motion icon), `data/DeviceMedia.kt` (reuse `openOriginal`)

**Interfaces:**
- Consumes: `TimelineItem.motion`, `Engine.motionVideo(path)`, `Engine.motionVideoFd(localId, fd)`, `Settings.motionAutoplay`, `AppViewModel.saveSettings`.
- Produces: `@Composable fun MotionOverlay(file: File?, playToken: Int)` — ExoPlayer, `volume = 0f`, `PlayerView(useController = false)`, plays on token change, fades out (300 ms) at `STATE_ENDED`; released on dispose.
- [ ] **Step 1: Implement:** on page activation with autoplay on: phone photo → `DeviceMedia.openOriginal` fd → `motionVideoFd` (any phone photo; a `null` result means no motion); PikPak still with `motion == true` → `motionVideo`. Cancel on page change. Hold (Telephoto `onLongClick`, only when not zoomed) replays. Toolbar Motion toggle persisting `motionAutoplay`. Timeline `MediaCell` shows a `MotionPhotosOn` icon when `item.motion` and kind is photo.
- [ ] **Step 2: Build check** — PASS.
- [ ] **Step 3: Manual check:** phone Motion Photo plays once; PikPak iOS Live pair plays; toggle off → hold plays.
- [ ] **Step 4: Commit** `feat(android): Live and Motion Photo playback`

### Task 14: Android Save to device and Share

**Files:**
- Create: `android/app/src/main/java/app/pikpakphotos/ui/BatchTransfer.kt`, `android/app/src/main/res/xml/file_paths.xml`
- Modify: `android/app/src/main/AndroidManifest.xml` (`androidx.core.content.FileProvider`, authority `${applicationId}.files`, `<cache-path name="core" path="core/"/>`), `ui/TimelineScreen.kt`, `ui/ViewerScreen.kt`, `ui/AppViewModel.kt`

**Interfaces:**
- Consumes: `remoteOriginal`, `SelectionCounts.savable/shareable`, `DeviceMedia.uriFor`.
- Produces:
  - `suspend fun saveToDevice(ctx: Context, file: File, displayName: String, kind: MediaKind): Uri` — `MediaStore` insert into `Images`/`Video` `VOLUME_EXTERNAL_PRIMARY`, `RELATIVE_PATH = "Pictures/PikPak Photos"`, `IS_PENDING = 1` while copying, then `0`. Pairs: still only. Embedded Motion Photos byte for byte.
  - `class BatchTransfer` (StateFlow `done/total`, `cancel()`, max 3 concurrent downloads).
- [ ] **Step 1: Implement Save:** download via `remoteOriginal`, `saveToDevice`, then `vm.refreshAll()`; message "Saved N".
- [ ] **Step 2: Implement Share:** phone items by MediaStore URI; PikPak items via `remoteOriginal` + `FileProvider.getUriForFile`; > 500 MB confirm; `Intent.ACTION_SEND` (1 item) / `ACTION_SEND_MULTIPLE` with `FLAG_GRANT_READ_URI_PERMISSION` and `ClipData`; progress dialog with Cancel.
- [ ] **Step 3: Build check** — PASS.
- [ ] **Step 4: Manual check:** save a cloud-only Pixel Motion Photo → appears in `Pictures/PikPak Photos`, still has motion in Google Photos, timeline badge Backed up after sync; share 3 mixed items.
- [ ] **Step 5: Commit** `feat(android): save to device and share for selections`

---

### Task 15: README and final verification

**Files:**
- Modify: `README.md` (replace "motion playback is not implemented yet"; document multi-select actions, zoom, pairing rule incl. 10 MB / 5 s / time match, sidecar `mo`/`pt`)

- [ ] **Step 1: Before relying on pairing in production, inspect the user's Takeout folder naming** (spec §1.2): list a sample of the Takeout `Camera` folder (PikPak web or the app's folder browser) for `*.MP.jpg`, extension-less `.MP`, `-edited` files. If a naming case is found that the rules miss, add a `pairing.rs` test for it and the minimal stem rule, in this task.
- [ ] **Step 2: Run** `cargo test -p pikpak_core`, `cargo clippy -p pikpak_core -- -D warnings`, Android `./gradlew testDebugUnitTest assembleDebug`, iOS build + test — all PASS.
- [ ] **Step 3: Commit** `docs: multi-select, zoom and motion`
