//! Size-capped cache directories.

use std::path::Path;
use std::time::SystemTime;

/// Delete the oldest-modified files in `dir` until the rest fit in `max_bytes`. A missing
/// directory is fine.
pub fn prune(dir: &Path, max_bytes: u64) -> std::io::Result<()> {
    prune_keeping(dir, max_bytes, None)
}

/// Like [`prune`], but never deletes `keep` (the file that was just written).
pub fn prune_keeping(dir: &Path, max_bytes: u64, keep: Option<&Path>) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut files: Vec<(SystemTime, std::path::PathBuf, u64)> = vec![];
    for e in entries {
        let e = e?;
        let meta = e.metadata()?;
        if meta.is_file() {
            files.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), e.path(), meta.len()));
        }
    }
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    files.sort();
    for (_, path, len) in files {
        if total <= max_bytes {
            break;
        }
        if keep == Some(path.as_path()) {
            continue;
        }
        std::fs::remove_file(&path)?;
        total -= len;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn put(dir: &Path, name: &str, len: usize, age_secs: u64) {
        let p = dir.join(name);
        std::fs::write(&p, vec![0; len]).unwrap();
        let t = SystemTime::now() - Duration::from_secs(age_secs);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn prune_removes_oldest_first() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "old", 40, 300);
        put(d.path(), "mid", 40, 200);
        put(d.path(), "new", 40, 100);
        prune(d.path(), 100).unwrap();
        assert!(!d.path().join("old").exists());
        assert!(d.path().join("mid").exists() && d.path().join("new").exists());
        prune(d.path(), 100).unwrap(); // already within the cap
        prune(&d.path().join("missing"), 0).unwrap();
        // Over the cap even alone: the protected file survives.
        prune_keeping(d.path(), 10, Some(&d.path().join("new"))).unwrap();
        assert!(!d.path().join("mid").exists() && d.path().join("new").exists());
    }
}
