# PikPak Photos

Google-Photos-style backup for iOS and Android that stores everything in your PikPak drive over WebDAV.

- Backs up the device folders (Android) or albums (iOS) you choose to `/<backup folder>/<folder>/` in PikPak. The backup folder defaults to `PikPak Photos` and can never be the PikPak root.
- Daily backup at a time you pick (default 02:00). Android uses WorkManager and retries every 30 min for the rest of the day if the battery or Wi-Fi conditions aren't met; it can also back up new photos right away (off by default). iOS uses BGProcessingTask, which starts at or after the set time when iOS allows, with uploads continuing in a background URLSession.
- Free up space: removes from the phone only the items that are verified in PikPak (size checked after upload).
- Delete from PikPak (explicit action in the viewer).
- One timeline of phone and PikPak media, including folders already in PikPak such as a Google Takeout. Phone items show only if they are in a folder selected for backup (videos only when video backup is on), or already in PikPak. Every item carries a badge: backed up, not backed up, uploading, failed, or in PikPak only.

## Layout

```
core/            Rust shared core (UniFFI): WebDAV client, SQLite index, backup planner,
                 date detection, remote scan, thumbnails index, timeline
core/tests/      end-to-end test against a real WebDAV server + optional live PikPak probe
android/         Kotlin + Jetpack Compose app
ios/             Swift + SwiftUI app (XcodeGen project spec)
scripts/         build-android.sh, build-ios.sh
docs/superpowers/specs/  design
```

## How the parts fit

The Rust `Engine` does all the logic. The native apps provide only what the OS owns:

- device media enumeration (MediaStore / PhotoKit)
- thumbnails (ImageDecoder / ImageIO, which handle HEIC; video frames)
- credentials (Android Keystore / iOS Keychain)
- the system delete confirmation
- background scheduling
- on iOS, the background URLSession upload

Upload flow:

1. `nextUploadBatch` reserves assets, creates the PikPak folders and picks a free name. Name clashes become `IMG_1 (2).jpg`.
2. The platform uploads: Android passes an open file descriptor to `executeUploadFd`; iOS exports the asset and runs the PUT in a background URLSession, then calls `completeExternalUpload`.
3. The core runs PROPFIND to verify the size before marking the item backed up. Only verified items can be freed.

Capture dates for PikPak files are resolved in this order:

1. Takeout sidecar JSON (`photoTakenTime`)
2. File name (`IMG_20250101_101010`, `PXL_…`, epoch milliseconds, WhatsApp/Screenshot patterns)
3. EXIF from a ranged read of the file head
4. MP4/MOV `mvhd` from ranged box reads
5. WebDAV modified time (low confidence; for Takeout this is the upload time)

Resolved dates and generated thumbnails are written to `/<backup folder>/.pikpak-photos/`, so a reinstall or a second phone doesn't redo the work.

A device photo whose exact file name and size already exist in PikPak (e.g. from Takeout) counts as backed up and is not uploaded again.

Live and Motion Photos:

- Android Motion Photos are a single file with the video embedded, uploaded byte for byte.
- iOS Live Photos are two files: the photo and its `.MOV`. Both are uploaded side by side with the same name (`IMG_5.HEIC` and `IMG_5.MOV`). Free up space only removes a Live Photo once both files are verified in PikPak. Deleting the photo from PikPak deletes its video too.
- The timeline shows the still only; motion playback is not implemented yet.

## Build

Requirements: Rust (with `rustup target add aarch64-linux-android x86_64-linux-android aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios`), `cargo install cargo-ndk`, JDK 17, Android SDK + NDK, Xcode, `brew install xcodegen`.

```sh
# Rust core tests
cargo test -p pikpak_core

# Android (Gradle runs scripts/build-android.sh on first build)
cd android && ./gradlew installDebug

# iOS
scripts/build-ios.sh
cd ios && xcodegen && open PikPakPhotos.xcodeproj
```

After changing Rust code, rerun `scripts/build-android.sh` / `scripts/build-ios.sh` (or `./gradlew -PrebuildCore installDebug`).

### Trying it without PikPak

```sh
cargo run -p pikpak_core --example devserver -- /tmp/devdav 4918
```

Then sign in with `http://10.0.2.2:4918` (Android emulator) or `http://localhost:4918` (iOS simulator) and any username/password.

### Live PikPak check

Put credentials in `.env` (git-ignored), then:

```sh
cargo test -p pikpak_core --test live_pikpak -- --nocapture
```

It only touches `PIKPAK_DAV_TEST_DIR` (default `/test/pikpak-photos-it`).

## Known limits (v1)

- Live Photo pairing is remembered only on the phone that uploaded it. After a reinstall, or on another phone, the `.MOV` shows as a separate short video, and deleting the photo there doesn't delete its video. Restoring a Live Photo back to the iPhone isn't implemented yet.
- iOS background timing is decided by the OS. Open the app for an immediate run.
- Large-video uploads aren't resumable (WebDAV PUT). A failed upload is retried from the start, up to 5 times.
- The first timeline pass over a big Takeout reads file heads for dates and downloads photos once to build thumbnails. Later installs reuse the shared index.
