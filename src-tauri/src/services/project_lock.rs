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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    Free,
    Held(Option<LockInfo>),
}

pub fn probe(locks_dir: &Path, canonical_path: &str) -> Result<Probe, io::Error> {
    fs::create_dir_all(locks_dir)?;
    let key = path_key(canonical_path);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(locks_dir.join(format!("{key}.lock")))?;
    match file.try_lock_shared() {
        Ok(()) => {
            file.unlock()?;
            Ok(Probe::Free)
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            Ok(Probe::Held(read_holder(locks_dir, canonical_path)))
        }
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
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
        Err(std::fs::TryLockError::WouldBlock) => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Err(LockError::AlreadyHeld),
                Err(std::fs::TryLockError::Error(error)) => return Err(LockError::Io(error)),
            }
        }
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
    fn second_acquire_on_same_path_fails_already_held() {
        let dir = tempdir().unwrap();
        let _a = acquire(dir.path(), "a", &info("a")).unwrap();
        assert!(matches!(
            acquire(dir.path(), "a", &info("a")),
            Err(LockError::AlreadyHeld)
        ));
    }

    #[test]
    fn dropping_lock_allows_reacquire() {
        let dir = tempdir().unwrap();
        let a = acquire(dir.path(), "a", &info("a")).unwrap();
        drop(a);
        assert!(acquire(dir.path(), "a", &info("a")).is_ok());
    }

    #[test]
    fn different_paths_do_not_conflict() {
        let dir = tempdir().unwrap();
        let _a = acquire(dir.path(), "a", &info("a")).unwrap();
        assert!(acquire(dir.path(), "b", &info("b")).is_ok());
    }

    #[test]
    fn sidecar_is_readable_while_lock_is_held() {
        let dir = tempdir().unwrap();
        let _a = acquire(dir.path(), "a", &info("a")).unwrap();
        assert_eq!(read_holder(dir.path(), "a"), Some(info("a")));
    }

    #[test]
    fn corrupt_sidecar_returns_none() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join(format!("{}.json", path_key("a"))), "{").unwrap();
        assert_eq!(read_holder(dir.path(), "a"), None);
    }

    #[test]
    fn stale_schema_sidecar_returns_none() {
        let dir = tempdir().unwrap();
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
    fn verbatim_prefixed_and_plain_paths_collide() {
        assert_eq!(path_key(r"\\?\C:\work"), path_key(r"C:\work"));
    }

    #[test]
    fn trailing_separator_variant_collides() {
        assert_eq!(path_key("/work/"), path_key("/work"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_case_variants_collide() {
        assert_eq!(path_key(r"C:\Work"), path_key(r"c:\work"));
    }

    #[test]
    fn probe_is_free_and_does_not_hold_its_file() {
        let dir = tempdir().unwrap();
        assert_eq!(probe(dir.path(), "a").unwrap(), Probe::Free);
        assert!(dir.path().join(format!("{}.lock", path_key("a"))).exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(acquire(dir.path(), "a", &info("a")).is_ok());
    }

    #[test]
    fn probe_reports_held_and_holder_info() {
        let dir = tempdir().unwrap();
        let _lock = acquire(dir.path(), "a", &info("a")).unwrap();
        assert_eq!(
            probe(dir.path(), "a").unwrap(),
            Probe::Held(Some(info("a")))
        );
    }

    #[test]
    fn acquire_survives_concurrent_shared_probes() {
        let dir = tempdir().unwrap();
        let locks = dir.path().to_path_buf();
        let probing = std::thread::spawn(move || {
            for _ in 0..500 {
                let _ = probe(&locks, "a");
            }
        });
        for _ in 0..50 {
            let lock = acquire(dir.path(), "a", &info("a")).unwrap();
            drop(lock);
        }
        probing.join().unwrap();
    }
}
