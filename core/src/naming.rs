//! Remote path rules: root/folder validation, joining, collision suffixes.

use crate::error::{CoreError, Result};

/// A single path segment a user typed (root name, folder name). Rejects empty, "/", "." and "..".
pub fn validate_segment(name: &str, what: &str) -> Result<String> {
    let t = name.trim();
    if t.is_empty() || t == "." || t == ".." {
        return Err(CoreError::Invalid { msg: format!("{what} must not be empty") });
    }
    if t.contains('/') || t.contains('\\') {
        return Err(CoreError::Invalid { msg: format!("{what} must not contain '/' or '\\'") });
    }
    if t.starts_with(".pikpak-photos") {
        return Err(CoreError::Invalid { msg: format!("{what} uses a reserved name") });
    }
    Ok(t.to_string())
}

/// Normalise an absolute remote path: leading '/', no trailing '/', no empty segments.
pub fn normalize(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    format!("/{}", parts.join("/"))
}

pub fn join(dir: &str, name: &str) -> String {
    let d = normalize(dir);
    if d == "/" {
        format!("/{name}")
    } else {
        format!("{d}/{name}")
    }
}

pub fn parent(path: &str) -> String {
    let p = normalize(path);
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].to_string(),
    }
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `IMG_1.jpg` + 2 -> `IMG_1 (2).jpg`; `README` + 3 -> `README (3)`.
pub fn with_suffix(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

/// Where an upload's bytes go before they are moved to `path`: `IMG_1.jpg` ->
/// `IMG_1.jpg.upload-<token>`. Not hidden: PikPak's WebDAV drops PUTs to names starting with '.'.
/// A fresh token per try matters: an interrupted PUT leaves a hidden placeholder that keeps its
/// name taken, so a retry under the same name would be stored as `name(1)`.
pub fn upload_temp_path(path: &str, token: &str) -> String {
    format!("{}.upload-{token}", normalize(path))
}

/// Name without its last extension: `IMG_1 (2).HEIC` -> `IMG_1 (2)`; `README` -> `README`.
pub fn stem(name: &str) -> &str {
    name.rfind('.').map_or(name, |i| &name[..i])
}

pub fn meta_dir(root: &str) -> String {
    join(root, ".pikpak-photos")
}

pub fn extension(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Is `path` equal to `root` or inside it?
pub fn is_within(path: &str, root: &str) -> bool {
    let p = normalize(path);
    let r = normalize(root);
    r == "/" || p == r || p.starts_with(&format!("{r}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix() {
        assert_eq!(with_suffix("IMG_1.jpg", 2), "IMG_1 (2).jpg");
        assert_eq!(with_suffix("a.tar.gz", 3), "a.tar (3).gz");
        assert_eq!(with_suffix("README", 2), "README (2)");
        assert_eq!(with_suffix(".hidden", 2), ".hidden (2)");
    }

    #[test]
    fn paths() {
        assert_eq!(normalize("a//b/"), "/a/b");
        assert_eq!(normalize("/"), "/");
        assert_eq!(join("/PikPak Photos", "Camera"), "/PikPak Photos/Camera");
        assert_eq!(join("/", "x"), "/x");
        assert_eq!(parent("/a/b/c.jpg"), "/a/b");
        assert_eq!(parent("/a"), "/");
        assert!(is_within("/a/b", "/a"));
        assert!(!is_within("/ab", "/a"));
        assert_eq!(stem("IMG_1 (2).HEIC"), "IMG_1 (2)");
        assert_eq!(stem("a.tar.gz"), "a.tar");
        assert_eq!(stem("README"), "README");
        assert_eq!(upload_temp_path("/a/IMG_1.jpg", "9f3c"), "/a/IMG_1.jpg.upload-9f3c");
    }

    #[test]
    fn segments() {
        assert!(validate_segment("", "root").is_err());
        assert!(validate_segment("/", "root").is_err());
        assert!(validate_segment("a/b", "root").is_err());
        assert!(validate_segment("..", "root").is_err());
        assert_eq!(validate_segment("  PikPak Photos ", "root").unwrap(), "PikPak Photos");
    }
}
