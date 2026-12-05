//! Minimal WebDAV client: PROPFIND, MKCOL, PUT (streaming), MOVE, ranged GET, DELETE.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::StreamExt;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use quick_xml::events::Event;
use reqwest::{Method, StatusCode};
use tokio::io::AsyncWriteExt;

use crate::error::{CoreError, Result};
use crate::naming;

const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavEntry {
    /// Absolute, decoded path relative to the server base ("/folder/file.jpg").
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_at: Option<i64>,
    pub etag: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Clone)]
pub struct DavClient {
    http: reqwest::Client,
    base: url::Url,
    auth: String,
    /// When the server last rate-limited us: no request that honours it goes out before this.
    /// Shared by every clone, so parallel uploads back off together.
    pause_until: Arc<Mutex<Option<Instant>>>,
}

/// Retries for a rate-limited request before giving up on it.
pub const RATE_LIMIT_RETRIES: u32 = 4;
const MAX_PAUSE: Duration = Duration::from_secs(300);

/// How long to wait after the `attempt`-th rate limit (0-based): the server's `Retry-After`
/// when it sent one, else 5 s, 15 s, 45 s, 135 s. Never more than five minutes.
pub fn rate_limit_delay(attempt: u32, retry_after_secs: Option<u64>) -> Duration {
    let d = match retry_after_secs {
        Some(s) => Duration::from_secs(s),
        None => Duration::from_secs(5 * 3u64.pow(attempt.min(6))),
    };
    d.min(MAX_PAUSE)
}

/// `Retry-After` as seconds from now; it may be a number or an HTTP date.
fn retry_after(resp: &reqwest::Response) -> Option<u64> {
    let v = resp.headers().get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(secs);
    }
    let at = httpdate::parse_http_date(v).ok()?;
    Some(at.duration_since(std::time::SystemTime::now()).map(|d| d.as_secs()).unwrap_or(0))
}

fn tls_config() -> rustls::ClientConfig {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

impl DavClient {
    pub fn new(server_url: &str, username: &str, password: &str) -> Result<Self> {
        let mut base = url::Url::parse(server_url.trim())
            .map_err(|e| CoreError::Invalid { msg: format!("server url: {e}") })?;
        if !matches!(base.scheme(), "http" | "https") {
            return Err(CoreError::Invalid { msg: "server url must be http(s)".into() });
        }
        if !base.path().ends_with('/') {
            let p = format!("{}/", base.path());
            base.set_path(&p);
        }
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls_config())
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(120))
            .user_agent("pikpak-photos/0.1")
            .build()?;
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
        );
        Ok(DavClient { http, base, auth, pause_until: Arc::new(Mutex::new(None)) })
    }

    pub fn url(&self, path: &str) -> String {
        let norm = naming::normalize(path);
        let encoded: Vec<String> = norm
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|s| utf8_percent_encode(s, SEGMENT).to_string())
            .collect();
        format!("{}{}", self.base, encoded.join("/"))
    }

    pub fn auth_headers(&self) -> HashMap<String, String> {
        HashMap::from([("Authorization".to_string(), self.auth.clone())])
    }

    fn req(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.http.request(method, self.url(path)).header("Authorization", &self.auth)
    }

    fn check(resp: &reqwest::Response, method: &str, path: &str) -> Result<()> {
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        Err(match status.as_u16() {
            401 | 403 => CoreError::Auth,
            404 => CoreError::NotFound { path: path.into() },
            s @ (429 | 503) => CoreError::RateLimited {
                status: s,
                method: method.into(),
                path: path.into(),
                retry_after_secs: retry_after(resp),
            },
            s => CoreError::Http { status: s, method: method.into(), path: path.into() },
        })
    }

    /// Hold every request that honours the server's rate limit until `wait` from now.
    pub fn pause(&self, wait: Duration) {
        let until = Instant::now() + wait;
        let mut p = self.pause_until.lock().unwrap_or_else(|e| e.into_inner());
        if p.is_none_or(|cur| cur < until) {
            *p = Some(until);
        }
    }

    /// Wait out a pause set by [`pause`](Self::pause).
    pub async fn wait_turn(&self) {
        loop {
            let until = *self.pause_until.lock().unwrap_or_else(|e| e.into_inner());
            match until {
                Some(t) if t > Instant::now() => tokio::time::sleep_until(t.into()).await,
                _ => return,
            }
        }
    }

    /// Send a request with a replayable body, waiting and retrying while rate-limited.
    async fn send_patiently(&self, rb: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let mut attempt = 0;
        loop {
            self.wait_turn().await;
            let resp = rb.try_clone().expect("replayable request").send().await?;
            let s = resp.status().as_u16();
            if (s == 429 || s == 503) && attempt < RATE_LIMIT_RETRIES {
                self.pause(rate_limit_delay(attempt, retry_after(&resp)));
                attempt += 1;
                continue;
            }
            return Ok(resp);
        }
    }

    pub async fn propfind(&self, path: &str, depth: u8) -> Result<Vec<DavEntry>> {
        const BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/><d:getetag/><d:getcontenttype/></d:prop></d:propfind>"#;
        let rb = self
            .req(Method::from_bytes(b"PROPFIND").unwrap(), path)
            .header("Depth", depth.to_string())
            .header("Content-Type", "application/xml; charset=utf-8")
            .timeout(Duration::from_secs(120))
            .body(BODY);
        let resp = self.send_patiently(rb).await?;
        Self::check(&resp, "PROPFIND", path)?;
        let body = resp.bytes().await?;
        parse_multistatus(&body, self.base.path())
    }

    /// Entry for `path`, or None if it does not exist.
    pub async fn stat(&self, path: &str) -> Result<Option<DavEntry>> {
        match self.propfind(path, 0).await {
            Ok(mut v) => {
                let want = naming::normalize(path);
                Ok(v.iter().position(|e| e.path == want).map(|i| v.swap_remove(i)).or(v.into_iter().next()))
            }
            Err(CoreError::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Children of a directory (the directory itself excluded).
    pub async fn list(&self, path: &str) -> Result<Vec<DavEntry>> {
        let me = naming::normalize(path);
        Ok(self.propfind(path, 1).await?.into_iter().filter(|e| e.path != me).collect())
    }

    pub async fn mkcol(&self, path: &str) -> Result<()> {
        let rb = self.req(Method::from_bytes(b"MKCOL").unwrap(), path).timeout(Duration::from_secs(60));
        let resp = self.send_patiently(rb).await?;
        // 405: already exists.
        if resp.status() == StatusCode::METHOD_NOT_ALLOWED {
            return Ok(());
        }
        Self::check(&resp, "MKCOL", path)
    }

    /// Create every missing directory along `path`.
    pub async fn mkdir_p(&self, path: &str) -> Result<()> {
        let norm = naming::normalize(path);
        if norm == "/" {
            return Ok(());
        }
        if let Some(e) = self.stat(&norm).await? {
            if e.is_dir {
                return Ok(());
            }
            return Err(CoreError::Invalid { msg: format!("{norm} exists and is a file") });
        }
        let mut cur = String::new();
        for seg in norm.split('/').filter(|s| !s.is_empty()) {
            cur.push('/');
            cur.push_str(seg);
            self.mkcol(&cur).await?;
        }
        Ok(())
    }

    pub async fn put_file(&self, path: &str, file: &Path) -> Result<()> {
        self.put_open_file(path, tokio::fs::File::open(file).await?).await
    }

    /// One try. A stream cannot be replayed, so on [`CoreError::RateLimited`] the caller
    /// retries with a fresh handle; this sets the shared pause first.
    pub async fn put_open_file(&self, path: &str, f: tokio::fs::File) -> Result<()> {
        self.put_open_file_try(path, f, 0).await
    }

    pub async fn put_open_file_try(&self, path: &str, f: tokio::fs::File, attempt: u32) -> Result<()> {
        self.wait_turn().await;
        let len = f.metadata().await?.len();
        let stream = tokio_util::io::ReaderStream::with_capacity(f, 256 * 1024);
        let resp = self
            .req(Method::PUT, path)
            .header("Content-Length", len)
            .header("Content-Type", "application/octet-stream")
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await?;
        let r = Self::check(&resp, "PUT", path);
        if let Err(CoreError::RateLimited { retry_after_secs, .. }) = &r {
            self.pause(rate_limit_delay(attempt, *retry_after_secs));
        }
        r
    }

    pub async fn put_bytes(&self, path: &str, data: Vec<u8>) -> Result<()> {
        let resp = self
            .req(Method::PUT, path)
            .timeout(Duration::from_secs(120))
            .body(data)
            .send()
            .await?;
        Self::check(&resp, "PUT", path)
    }

    /// Up to `len` bytes from `offset`. Works even if the server ignores Range:
    /// the body is read only until enough bytes arrive, then the connection is dropped.
    pub async fn get_range(&self, path: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(vec![]);
        }
        let resp = self
            .req(Method::GET, path)
            .header("Range", format!("bytes={}-{}", offset, offset + len - 1))
            .timeout(Duration::from_secs(120))
            .send()
            .await?;
        let status = resp.status();
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            return Ok(vec![]);
        }
        Self::check(&resp, "GET", path)?;
        let mut skip = if status == StatusCode::PARTIAL_CONTENT { 0 } else { offset };
        let mut out = Vec::with_capacity(len.min(1 << 20) as usize);
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let mut chunk = &chunk?[..];
            if skip > 0 {
                let n = (skip as usize).min(chunk.len());
                chunk = &chunk[n..];
                skip -= n as u64;
            }
            let need = len as usize - out.len();
            out.extend_from_slice(&chunk[..need.min(chunk.len())]);
            if out.len() as u64 >= len {
                break;
            }
        }
        Ok(out)
    }

    pub async fn get_bytes(&self, path: &str) -> Result<Vec<u8>> {
        let resp = self.req(Method::GET, path).timeout(Duration::from_secs(120)).send().await?;
        Self::check(&resp, "GET", path)?;
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn download(&self, path: &str, dest: &Path) -> Result<u64> {
        let resp = self.req(Method::GET, path).send().await?;
        Self::check(&resp, "GET", path)?;
        let tmp = dest.with_extension("part");
        let mut f = tokio::fs::File::create(&tmp).await?;
        let mut stream = resp.bytes_stream();
        let mut n = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            n += chunk.len() as u64;
            f.write_all(&chunk).await?;
        }
        f.flush().await?;
        drop(f);
        tokio::fs::rename(&tmp, dest).await?;
        Ok(n)
    }

    /// Rename `from` to `to`, never replacing an existing `to`. PikPak answers 500 rather than
    /// 412 when `to` is taken, including by a hidden placeholder of an interrupted upload.
    pub async fn move_to(&self, from: &str, to: &str) -> Result<()> {
        let rb = self
            .req(Method::from_bytes(b"MOVE").unwrap(), from)
            .header("Destination", self.url(to))
            .header("Overwrite", "F")
            .timeout(Duration::from_secs(60));
        let resp = self.send_patiently(rb).await?;
        Self::check(&resp, "MOVE", from)
    }

    pub async fn delete(&self, path: &str) -> Result<()> {
        let resp = self
            .req(Method::DELETE, path)
            .timeout(Duration::from_secs(60))
            .send()
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        Self::check(&resp, "DELETE", path)
    }
}

fn local(name: &str) -> &str {
    match name.rfind(':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

fn resolve_entity(name: &str) -> Option<String> {
    Some(match name {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" => "'".into(),
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => num.parse().ok()?,
            };
            char::from_u32(code)?.to_string()
        }
    })
}

/// Turn an href (absolute URL or absolute path, percent-encoded) into a decoded path
/// relative to the server base path.
fn href_to_path(href: &str, base_path: &str) -> String {
    let path_part = match url::Url::parse(href) {
        Ok(u) => u.path().to_string(),
        Err(_) => href.to_string(),
    };
    let decoded = percent_decode_str(&path_part).decode_utf8_lossy().to_string();
    let base_decoded = percent_decode_str(base_path).decode_utf8_lossy().to_string();
    let rel = decoded.strip_prefix(base_decoded.trim_end_matches('/')).unwrap_or(&decoded);
    naming::normalize(rel)
}

pub fn parse_multistatus(xml: &[u8], base_path: &str) -> Result<Vec<DavEntry>> {
    #[derive(Default)]
    struct Resp {
        href: String,
        ok: bool,
        is_dir: bool,
        size: u64,
        mtime: Option<i64>,
        etag: Option<String>,
        ctype: Option<String>,
    }
    #[derive(Default, Clone)]
    struct Props {
        is_dir: bool,
        size: Option<u64>,
        mtime: Option<i64>,
        etag: Option<String>,
        ctype: Option<String>,
    }

    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut out = Vec::new();
    let mut cur: Option<Resp> = None;
    let mut props = Props::default();
    let mut status_ok = true;
    let mut text = String::new();

    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|e| CoreError::Invalid { msg: format!("bad PROPFIND xml: {e}") })?;
        match ev {
            Event::Start(e) => {
                let name = local(e.name().as_ref()).to_string();
                match name.as_str() {
                    "response" => cur = Some(Resp::default()),
                    "propstat" => {
                        props = Props::default();
                        status_ok = true;
                    }
                    _ => {}
                }
                stack.push(name);
                text.clear();
            }
            Event::Empty(e) => {
                if local(e.name().as_ref()) == "collection" {
                    props.is_dir = true;
                }
            }
            Event::Text(t) => {
                text.push_str(&t.into_inner());
            }
            Event::CData(t) => text.push_str(&t.into_inner()),
            Event::GeneralRef(r) => {
                let name = r.into_inner().to_string();
                if let Some(s) = resolve_entity(&name) {
                    text.push_str(&s);
                }
            }
            Event::End(_) => {
                let name = stack.pop().unwrap_or_default();
                let t = text.trim().to_string();
                match name.as_str() {
                    "href" => {
                        if let Some(c) = cur.as_mut() {
                            if stack.last().map(|s| s.as_str()) == Some("response") {
                                c.href = t;
                            }
                        }
                    }
                    "getcontentlength" => props.size = t.parse().ok(),
                    "getlastmodified" => {
                        props.mtime = httpdate::parse_http_date(&t)
                            .ok()
                            .and_then(|st| st.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64)
                            .or_else(|| {
                                chrono::DateTime::parse_from_rfc3339(&t).ok().map(|d| d.timestamp())
                            })
                    }
                    "getetag" => props.etag = Some(t.trim_matches('"').to_string()).filter(|s| !s.is_empty()),
                    "getcontenttype" => props.ctype = Some(t).filter(|s| !s.is_empty()),
                    "status" => {
                        if stack.last().map(|s| s.as_str()) == Some("propstat") {
                            status_ok = t.contains(" 200");
                        }
                    }
                    "propstat" => {
                        if let Some(c) = cur.as_mut() {
                            if status_ok {
                                c.ok = true;
                                c.is_dir |= props.is_dir;
                                if let Some(s) = props.size {
                                    c.size = s;
                                }
                                c.mtime = c.mtime.or(props.mtime);
                                c.etag = c.etag.take().or(props.etag.clone());
                                c.ctype = c.ctype.take().or(props.ctype.clone());
                            }
                        }
                    }
                    "response" => {
                        if let Some(c) = cur.take() {
                            if !c.href.is_empty() {
                                let is_dir = c.is_dir || c.href.ends_with('/');
                                out.push(DavEntry {
                                    path: href_to_path(&c.href, base_path),
                                    is_dir,
                                    size: if is_dir { 0 } else { c.size },
                                    modified_at: c.mtime,
                                    etag: c.etag,
                                    content_type: c.ctype,
                                });
                            }
                        }
                    }
                    _ => {}
                }
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multistatus() {
        let xml = br#"<?xml version="1.0"?>
<D:multistatus xmlns:D="DAV:">
 <D:response><D:href>/dav/Camera/</D:href>
  <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype>
   <D:getlastmodified>Tue, 01 Dec 2026 11:14:00 GMT</D:getlastmodified></D:prop>
   <D:status>HTTP/1.1 200 OK</D:status></D:propstat>
 </D:response>
 <D:response><D:href>https://h/dav/Camera/IMG%20%26%201.jpg</D:href>
  <D:propstat><D:prop><D:resourcetype/><D:getcontentlength>1234</D:getcontentlength>
   <D:getetag>"abc"</D:getetag><D:getcontenttype>image/png</D:getcontenttype></D:prop>
   <D:status>HTTP/1.1 200 OK</D:status></D:propstat>
  <D:propstat><D:prop><D:getcontentlength/></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat>
 </D:response>
 <D:response><D:href>/dav/Camera/a&amp;b.mp4</D:href>
  <D:propstat><D:prop><D:getcontentlength>9</D:getcontentlength></D:prop>
   <D:status>HTTP/1.1 200 OK</D:status></D:propstat>
 </D:response>
</D:multistatus>"#;
        let v = parse_multistatus(xml, "/dav/").unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].path, "/Camera");
        assert!(v[0].is_dir);
        assert!(v[0].modified_at.is_some());
        assert_eq!(v[1].path, "/Camera/IMG & 1.jpg");
        assert_eq!(v[1].size, 1234);
        assert_eq!(v[1].etag.as_deref(), Some("abc"));
        assert!(!v[1].is_dir);
        assert_eq!(v[2].path, "/Camera/a&b.mp4");
    }

    #[test]
    fn encodes_urls() {
        let c = DavClient::new("https://dav.example.com", "u", "p").unwrap();
        assert_eq!(c.url("/PikPak Photos/IMG #1.jpg"), "https://dav.example.com/PikPak%20Photos/IMG%20%231.jpg");
        let c = DavClient::new("https://h/dav", "u", "p").unwrap();
        assert_eq!(c.url("/a"), "https://h/dav/a");
    }
}
