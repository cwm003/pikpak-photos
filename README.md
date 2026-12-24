<p align="center">
  <img src="docs/brand/icon/png/app-icon-1024.png" width="128" alt="PikPak Photos icon">
</p>

<h1 align="center">PikPak Photos</h1>

<p align="center">
  Google-Photos-style backup for Android and iOS that keeps everything in your own PikPak drive, over WebDAV.
</p>

<p align="center">
  <a href="https://github.com/cwm003/pikpak-photos/releases/latest">Download APK</a> ·
  <a href="#ios">iOS</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="LICENSE">MIT License</a>
</p>

> **Unofficial.** This project is not affiliated with, endorsed by, or connected to PikPak or Google. It talks to PikPak only through the public WebDAV endpoint that PikPak offers its users. Your credentials stay on your phone (Android Keystore / iOS Keychain) and are sent only to the WebDAV server you enter.

## Features

- **Automatic backup** of the device folders (Android) or albums (iOS) you pick, into `/<backup folder>/<folder>/` in PikPak. The backup folder defaults to `PikPak Photos` and can never be the PikPak root.
- **Daily schedule** at a time you choose (default 02:00), with optional Wi-Fi-only and charging-only conditions. Android can also back up new photos as soon as they appear (off by default).
- **Free up space**: removes from the phone only items that are verified in PikPak (size checked after upload).
- **One timeline** of phone and PikPak media, including folders already in PikPak such as a Google Takeout. Each item has a badge: backed up, not backed up, uploading, failed, or in PikPak only.
- **Takeout-aware dates**: capture dates come from Takeout JSON sidecars, file names, EXIF or MP4 metadata, not the upload time.
- **Shared index**: resolved dates and thumbnails are stored in PikPak, so a reinstall or a second phone doesn't redo the work.
- **Live / Motion Photos** are uploaded intact (see [Known limits](#known-limits-v1)).
- Delete from PikPak from the viewer. On Android also: multi-select, pinch zoom, save to device, and share.

## Platform status

| | Android | iOS |
|---|---|---|
| Ready-made build | APK on [Releases](https://github.com/cwm003/pikpak-photos/releases/latest) | None. Build it yourself with Xcode (see [iOS](#ios)) |
| Minimum OS | Android 11 (API 30) | iOS 17 |
| Background backup | WorkManager, runs at the set time; retries every 30 min that day if conditions aren't met | BGProcessingTask; iOS decides when it runs (at or after the set time) |
| Upload | Streams from the file descriptor | Exports the asset, then a background URLSession PUT |
| Live / Motion Photos | Motion Photo uploaded as one file | Photo and `.MOV` uploaded side by side |
| Motion playback in viewer | Yes | Not yet |
| Multi-select, zoom, save, share | Yes | Not yet |

## Install

### Android

1. Download `pikpak-photos-<version>.apk` from the [latest release](https://github.com/cwm003/pikpak-photos/releases/latest).
2. Open it on your phone and allow installs from your browser or file manager when Android asks.
3. Sign in (see [First run](#first-run)).

The APK supports `arm64-v8a` (nearly every phone) and `x86_64` (emulators). Updates install over the previous version because every release is signed with the same key.

### iOS

There is no App Store or TestFlight build, and no `.ipa` on the Releases page. Apple only lets an app run on an iPhone if it is signed by an Apple developer account, so you build and sign it yourself:

1. On a Mac, install Xcode, Rust and XcodeGen (see [Requirements](#requirements)).
2. Build the Rust core and generate the project:
   ```sh
   scripts/build-ios.sh
   cd ios && xcodegen && open PikPakPhotos.xcodeproj
   ```
3. In Xcode, select the **PikPakPhotos** target, open **Signing & Capabilities**, choose your Team, and change the bundle identifier to something unique (for example `com.yourname.pikpakphotos`).
4. Connect your iPhone, select it as the run destination, and press Run. On the phone, enable Developer Mode (Settings › Privacy & Security) and trust your developer certificate (Settings › General › VPN & Device Management) if iOS asks.

With a **free Apple ID** the app stops launching after 7 days; run it from Xcode again to re-sign it (your data and settings stay). A paid Apple Developer account extends this to one year. Tools such as AltStore or SideStore can re-sign automatically if you prefer not to open Xcode each week.

## First run

1. **Server**: `https://dav.pikpak.ai` (prefilled).
2. **Username / password**: your PikPak WebDAV credentials, shown in PikPak's WebDAV settings.
3. Pick the folders or albums to back up and the daily backup time.

To try the app without a PikPak account, build it from source and use the local test server in [Trying it without PikPak](#trying-it-without-pikpak).

## How it works

### Layout

```
core/            Rust shared core (UniFFI): WebDAV client, SQLite index, backup planner,
                 date detection, remote scan, thumbnails index, timeline
core/tests/      end-to-end test against a real WebDAV server + optional live PikPak probe
android/         Kotlin + Jetpack Compose app
ios/             Swift + SwiftUI app (XcodeGen project spec)
scripts/         build-android.sh, build-ios.sh
docs/brand/      app icon sources and exports
```

### How the parts fit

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

## Build from source

### Requirements

- Rust, with the mobile targets:
  `rustup target add aarch64-linux-android x86_64-linux-android aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios`
- `cargo install cargo-ndk`
- Android: JDK 17, Android SDK + NDK (set `ANDROID_HOME`)
- iOS: Xcode and `brew install xcodegen`

```sh
# Rust core tests
cargo test -p pikpak_core

# Android debug build on a connected device (Gradle runs scripts/build-android.sh on first build)
cd android && ./gradlew installDebug

# iOS
scripts/build-ios.sh
cd ios && xcodegen && open PikPakPhotos.xcodeproj
```

After changing Rust code, rerun `scripts/build-android.sh` / `scripts/build-ios.sh` (or `./gradlew -PrebuildCore installDebug`).

### Signed Android release

`./gradlew -PrebuildCore assembleRelease` writes `android/app/build/outputs/apk/release/app-release.apk`. It is signed with the key named in `~/.gradle/gradle.properties`:

```properties
PIKPAK_RELEASE_STORE_FILE=/path/to/release.jks
PIKPAK_RELEASE_STORE_PASSWORD=...
PIKPAK_RELEASE_KEY_ALIAS=...
PIKPAK_RELEASE_KEY_PASSWORD=...
```

Without those properties the release build falls back to your debug key. An APK signed with a different key can't update the one from the Releases page; uninstall it first.

### Trying it without PikPak

```sh
cargo run -p pikpak_core --example devserver -- /tmp/devdav 4918
```

Then sign in with `http://10.0.2.2:4918` (Android emulator, debug build only; release builds refuse plain HTTP) or `http://localhost:4918` (iOS simulator) and any username/password.

### Live PikPak check

Put credentials in `.env` (git-ignored), then:

```sh
cargo test -p pikpak_core --test live_pikpak -- --nocapture
```

It only touches `PIKPAK_DAV_TEST_DIR` (default `/test/pikpak-photos-it`).

## Known limits (v1)

- Live Photo pairing is remembered only on the phone that uploaded it. After a reinstall, or on another phone, the `.MOV` shows as a separate short video, and deleting the photo there doesn't delete its video. Restoring a Live Photo back to the iPhone isn't implemented yet.
- iOS background timing is decided by the OS. Open the app for an immediate run.
- Large-video uploads aren't resumable (WebDAV PUT). A failed upload is retried from the start, up to 5 times; **Back up now** tries failed files again regardless.
- The first timeline pass over a big Takeout reads file heads for dates and downloads photos once to build thumbnails. Later installs reuse the shared index.

## Contributing

Issues and pull requests are welcome. Please run `cargo test -p pikpak_core` and `cd android && ./gradlew testDebugUnitTest` before sending a change, and keep platform code limited to what the OS owns; logic belongs in the Rust core.

## License

[MIT](LICENSE). PikPak is a trademark of its owner; the name is used here only to describe what the app connects to.
