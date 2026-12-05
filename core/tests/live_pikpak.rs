//! Live checks against the real PikPak WebDAV server.
//! Runs only when `.env` (repo root) has PIKPAK_DAV_USER / PIKPAK_DAV_PASS.
//! Touches nothing outside PIKPAK_DAV_TEST_DIR (default /test/pikpak-photos-it).
//!
//!   cargo test -p pikpak_core --test live_pikpak -- --nocapture

use std::collections::HashMap;

use pikpak_core::dav::DavClient;

fn env() -> Option<HashMap<String, String>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../.env");
    let text = std::fs::read_to_string(path).ok()?;
    let mut m: HashMap<String, String> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    for k in ["PIKPAK_DAV_URL", "PIKPAK_DAV_USER", "PIKPAK_DAV_PASS", "PIKPAK_DAV_TEST_DIR"] {
        if let Ok(v) = std::env::var(k) {
            m.insert(k.into(), v);
        }
    }
    if m.get("PIKPAK_DAV_USER").map_or(true, |v| v.is_empty()) || m.get("PIKPAK_DAV_PASS").map_or(true, |v| v.is_empty()) {
        return None;
    }
    Some(m)
}

#[tokio::test(flavor = "multi_thread")]
async fn probe_pikpak_webdav() {
    let Some(env) = env() else {
        eprintln!("skipped: PikPak credentials not set in .env");
        return;
    };
    let url = env.get("PIKPAK_DAV_URL").cloned().unwrap_or("https://dav.pikpak.ai".into());
    let dir = env.get("PIKPAK_DAV_TEST_DIR").cloned().unwrap_or("/test/pikpak-photos-it".into());
    assert!(dir.trim_matches('/').contains('/') || dir.contains("test"), "refusing non-scratch dir {dir}");
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dav = DavClient::new(&url, &env["PIKPAK_DAV_USER"], &env["PIKPAK_DAV_PASS"]).unwrap();

    let root = dav.propfind("/", 1).await.expect("PROPFIND / (auth?)");
    eprintln!("root entries: {}", root.len());
    for e in root.iter().take(10) {
        eprintln!("  {:?}", e);
    }

    dav.mkdir_p(&format!("{dir}/nested/deeper")).await.expect("MKCOL nested");

    // PUT + verify size.
    let body: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let file = std::env::temp_dir().join("pikpak-photos-it.bin");
    std::fs::write(&file, &body).unwrap();
    let remote = format!("{dir}/nested/IMG 20250101_101010 #1.jpg");
    dav.put_file(&remote, &file).await.expect("PUT");
    let st = dav.stat(&remote).await.unwrap().expect("stat after PUT");
    eprintln!("after PUT: {st:?}");
    assert_eq!(st.size, body.len() as u64);

    // Range support.
    let part = dav.get_range(&remote, 1000, 16).await.unwrap();
    assert_eq!(part, body[1000..1016].to_vec(), "ranged GET");
    let probe = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(dav.url(&remote))
        .headers({
            let mut h = reqwest::header::HeaderMap::new();
            for (k, v) in dav.auth_headers() {
                h.insert(reqwest::header::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
            }
            h.insert("Range", "bytes=0-15".parse().unwrap());
            h
        })
        .send()
        .await
        .unwrap();
    eprintln!(
        "GET without redirect-follow: status={} location={:?} accept-ranges={:?}",
        probe.status(),
        probe.headers().get("location"),
        probe.headers().get("accept-ranges")
    );

    // Listing depth 1.
    let listed = dav.list(&format!("{dir}/nested")).await.unwrap();
    eprintln!("listed: {listed:?}");
    assert!(listed.iter().any(|e| e.path == remote));

    // Cleanup.
    dav.delete(&remote).await.unwrap();
    assert!(dav.stat(&remote).await.unwrap().is_none());
    dav.delete(&format!("{dir}/nested")).await.unwrap();
}

/// Uploads go to a throwaway name and are then moved into place (see `naming::upload_temp_path`).
/// Checks the two things that relies on: MOVE renames for real, and MOVE never replaces a taken
/// name. (Not exercised here, to keep the account clean: an interrupted PUT leaves a hidden
/// placeholder WebDAV cannot see or delete, and a later PUT to that name is stored as `name(1)`.)
#[tokio::test(flavor = "multi_thread")]
async fn move_into_place_on_pikpak() {
    let Some(env) = env() else {
        eprintln!("skipped: PikPak credentials not set in .env");
        return;
    };
    let url = env.get("PIKPAK_DAV_URL").cloned().unwrap_or("https://dav.pikpak.ai".into());
    let dir = env.get("PIKPAK_DAV_TEST_DIR").cloned().unwrap_or("/test/pikpak-photos-it".into());
    assert!(dir.trim_matches('/').contains('/') || dir.contains("test"), "refusing non-scratch dir {dir}");
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dav = DavClient::new(&url, &env["PIKPAK_DAV_USER"], &env["PIKPAK_DAV_PASS"]).unwrap();
    let dir = format!("{dir}/move-{}", std::process::id());
    dav.mkdir_p(&dir).await.expect("MKCOL");

    let fin = format!("{dir}/clip.mp4");
    let tmp1 = pikpak_core::naming::upload_temp_path(&fin, "t1");
    dav.put_bytes(&tmp1, vec![1; 1000]).await.expect("PUT temp");
    dav.move_to(&tmp1, &fin).await.expect("MOVE into place");
    assert_eq!(dav.stat(&fin).await.unwrap().expect("moved").size, 1000);

    let tmp2 = pikpak_core::naming::upload_temp_path(&fin, "t2");
    dav.put_bytes(&tmp2, vec![2; 10]).await.expect("PUT temp 2");
    let err = dav.move_to(&tmp2, &fin).await.expect_err("MOVE onto a taken name must fail");
    eprintln!("MOVE onto taken name: {err}");
    assert_eq!(dav.stat(&fin).await.unwrap().expect("still there").size, 1000, "not replaced");

    dav.delete(&tmp2).await.unwrap();
    dav.delete(&fin).await.unwrap();
    dav.delete(&dir).await.unwrap();
}
