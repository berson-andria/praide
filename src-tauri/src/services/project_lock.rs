use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockInfo {
    pub pid: u32,
    pub window_label: String,
    pub path: String,
    pub schema_version: u32,
}

#[derive(Debug)]
pub enum LockError {
    AlreadyHeld,
    Io(io::Error),
}

pub struct ProjectLock {
    _file: File,
    key: String,
}

impl ProjectLock {
    pub fn key(&self) -> &str {
        &self.key
    }
}

pub fn path_key(canonical_path: &str) -> String {
    let mut normalized = if let Some(path) = canonical_path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{path}")
    } else {
        canonical_path
            .strip_prefix(r"\\?\")
            .unwrap_or(canonical_path)
            .to_owned()
    };
    while (normalized.ends_with('/') || normalized.ends_with('\\'))
        && Path::new(&normalized).parent().is_some()
    {
        normalized.pop();
    }
    let normalized = if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    };
    blake3::hash(normalized.as_bytes()).to_hex().to_string()
}

pub fn acquire(
    locks_dir: &Path,
    canonical_path: &str,
    info: &LockInfo,
) -> Result<ProjectLock, LockError> {
    fs::create_dir_all(locks_dir).map_err(LockError::Io)?;
    let key = path_key(canonical_path);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(locks_dir.join(format!("{key}.lock")))
        .map_err(LockError::Io)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Err(LockError::AlreadyHeld),
        Err(std::fs::TryLockError::Error(error)) => return Err(LockError::Io(error)),
    }
    write_holder(locks_dir, &key, info);
    Ok(ProjectLock { _file: file, key })
}

pub fn read_holder(locks_dir: &Path, canonical_path: &str) -> Option<LockInfo> {
    let path = locks_dir.join(format!("{}.json", path_key(canonical_path)));
    let info: LockInfo = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (info.schema_version == 1 && path_key(&info.path) == path_key(canonical_path)).then_some(info)
}

fn write_holder(locks_dir: &Path, key: &str, info: &LockInfo) {
    let Ok(bytes) = serde_json::to_vec(info) else {
        return;
    };
    let temp = locks_dir.join(format!("{key}.{}.tmp", std::process::id()));
    if fs::write(&temp, bytes).is_ok() {
        let _ = fs::rename(temp, locks_dir.join(format!("{key}.json")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn info(path: &str) -> LockInfo {
        LockInfo {
            pid: std::process::id(),
            window_label: "test".into(),
            path: path.into(),
            schema_version: 1,
        }
    }

    #[test]
    fn locks_conflict_release_and_sidecar_is_advisory() {
        let dir = tempdir().unwrap();
        let a = acquire(dir.path(), "a", &info("a")).unwrap();
        assert!(matches!(
            acquire(dir.path(), "a", &info("a")),
            Err(LockError::AlreadyHeld)
        ));
        assert_eq!(read_holder(dir.path(), "a"), Some(info("a")));
        assert!(acquire(dir.path(), "b", &info("b")).is_ok());
        drop(a);
        assert!(acquire(dir.path(), "a", &info("a")).is_ok());
        fs::write(dir.path().join(format!("{}.json", path_key("a"))), "{").unwrap();
        assert_eq!(read_holder(dir.path(), "a"), None);
        fs::write(
            dir.path().join(format!("{}.json", path_key("a"))),
            serde_json::to_vec(&LockInfo {
                schema_version: 0,
                ..info("a")
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(read_holder(dir.path(), "a"), None);
    }

    #[test]
    fn strips_verbatim_prefix_and_trailing_separator() {
        assert_eq!(path_key(r"\\?\C:\work"), path_key(r"C:\work"));
        assert_eq!(path_key("/work/"), path_key("/work"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_keys_ignore_case() {
        assert_eq!(path_key(r"C:\Work"), path_key(r"c:\work"));
    }
}
