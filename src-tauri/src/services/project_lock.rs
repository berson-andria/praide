use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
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
    file: File,
    locks_dir: PathBuf,
    key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    Free,
    Held(Option<LockInfo>),
}

pub fn probe(locks_dir: &Path, canonical_path: &str) -> Result<Probe, io::Error> {
    let key = path_key(canonical_path);
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .open(locks_dir.join(format!("{key}.lock")))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Probe::Free),
        Err(error) => return Err(error),
    };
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

impl Drop for ProjectLock {
    fn drop(&mut self) {
        remove_file_best_effort(&self.locks_dir.join(format!("{}.json", self.key)));
        remove_file_best_effort(&self.locks_dir.join(format!("{}.lock", self.key)));
        let _ = self.file.unlock();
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
    let lock_path = locks_dir.join(format!("{key}.lock"));
    let mut last_error = None;
    for _ in 0..5 {
        let file = match OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
        {
            Ok(file) => file,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(50));
                match file.try_lock() {
                    Ok(()) => {}
                    Err(std::fs::TryLockError::WouldBlock) => {
                        return Err(LockError::AlreadyHeld);
                    }
                    Err(std::fs::TryLockError::Error(error)) => {
                        return Err(LockError::Io(error));
                    }
                }
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(LockError::Io(error)),
        }
        match verify_lock_file(&file, &lock_path) {
            Ok(true) => {
                write_holder(locks_dir, &key, info);
                return Ok(ProjectLock {
                    file,
                    locks_dir: locks_dir.to_path_buf(),
                    key,
                });
            }
            Ok(false) => {
                last_error = Some(io::Error::new(
                    io::ErrorKind::Other,
                    "lock file identity changed during acquisition",
                ));
            }
            Err(error) => last_error = Some(error),
        }
        drop(file);
    }
    Err(LockError::Io(last_error.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::Other, "could not verify lock file identity")
    })))
}

fn verify_lock_file(file: &File, path: &Path) -> io::Result<bool> {
    let path_file = OpenOptions::new().read(true).write(true).open(path)?;
    same_file(file, &path_file)
}

#[cfg(unix)]
fn same_file(left: &File, right: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let left = left.metadata()?;
    let right = right.metadata()?;
    Ok(left.dev() == right.dev() && left.ino() == right.ino())
}

#[cfg(windows)]
fn same_file(left: &File, right: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    fn identity(file: &File) -> io::Result<(u32, u32, u32)> {
        let mut information: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let succeeded =
            unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut information) };
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            information.dwVolumeSerialNumber,
            information.nFileIndexHigh,
            information.nFileIndexLow,
        ))
    }

    Ok(identity(left)? == identity(right)?)
}

#[cfg(not(any(unix, windows)))]
fn same_file(_left: &File, _right: &File) -> io::Result<bool> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "lock file identity verification is unsupported on this platform",
    ))
}

pub fn sweep_stale(locks_dir: &Path) {
    let entries = match fs::read_dir(locks_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            tauri_plugin_log::log::debug!("could not read project lock directory: {error}");
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tauri_plugin_log::log::debug!("could not read project lock entry: {error}");
                continue;
            }
        };
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if let Some(key) = name.strip_suffix(".lock") {
            sweep_lock_file(locks_dir, key, &path);
        }
    }

    let entries = match fs::read_dir(locks_dir) {
        Ok(entries) => entries,
        Err(error) => {
            tauri_plugin_log::log::debug!("could not reread project lock directory: {error}");
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tauri_plugin_log::log::debug!("could not read project lock entry: {error}");
                continue;
            }
        };
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if let Some(key) = name.strip_suffix(".json") {
            if !locks_dir.join(format!("{key}.lock")).is_file() {
                remove_file_best_effort(&path);
            }
        } else if name.ends_with(".focus") {
            if is_old_or_unparsable(&path, Duration::from_secs(10), is_valid_focus_request) {
                remove_file_best_effort(&path);
            }
        } else if name.ends_with(".tmp") && is_older_than(&path, Duration::from_secs(60)) {
            remove_file_best_effort(&path);
        }
    }
}

fn sweep_lock_file(locks_dir: &Path, key: &str, path: &Path) {
    let file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                tauri_plugin_log::log::debug!(
                    "could not open stale project lock {path:?}: {error}"
                );
            }
            return;
        }
    };
    match file.try_lock() {
        Ok(()) => {
            remove_file_best_effort(&locks_dir.join(format!("{key}.json")));
            remove_file_best_effort(path);
            let _ = file.unlock();
        }
        Err(std::fs::TryLockError::WouldBlock) => {}
        Err(std::fs::TryLockError::Error(error)) => {
            tauri_plugin_log::log::debug!("could not lock stale project lock {path:?}: {error}");
        }
    }
}

fn is_valid_focus_request(path: &Path) -> bool {
    super::project_focus::is_valid_request(path)
}

fn is_old_or_unparsable(
    path: &Path,
    max_age: Duration,
    is_parsable: impl FnOnce(&Path) -> bool,
) -> bool {
    !is_parsable(path) || is_older_than(path, max_age)
}

fn is_older_than(path: &Path, age: Duration) -> bool {
    let modified = match fs::metadata(path).and_then(|metadata| metadata.modified()) {
        Ok(modified) => modified,
        Err(error) => {
            tauri_plugin_log::log::debug!("could not check age of {path:?}: {error}");
            return false;
        }
    };
    SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|elapsed| elapsed > age)
}

fn remove_file_best_effort(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        if error.kind() != io::ErrorKind::NotFound {
            tauri_plugin_log::log::debug!(
                "could not remove project lock artifact {path:?}: {error}"
            );
        }
    }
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
        let lock_path = dir.path().join(format!("{}.lock", path_key("a")));
        assert!(lock_path.exists());
        drop(a);
        assert!(!lock_path.exists());
        let b = acquire(dir.path(), "a", &info("a")).unwrap();
        assert!(lock_path.exists());
        drop(b);
    }

    #[test]
    fn dropping_lock_removes_lock_and_holder_files() {
        let dir = tempdir().unwrap();
        let lock = acquire(dir.path(), "a", &info("a")).unwrap();
        let key = path_key("a");
        let lock_path = dir.path().join(format!("{key}.lock"));
        let holder_path = dir.path().join(format!("{key}.json"));
        assert!(lock_path.exists());
        assert!(holder_path.exists());
        drop(lock);
        assert!(!lock_path.exists());
        assert!(!holder_path.exists());
    }

    #[test]
    fn verify_rejects_a_handle_to_a_deleted_lock_file() {
        let dir = tempdir().unwrap();
        let lock = acquire(dir.path(), "a", &info("a")).unwrap();
        let lock_path = dir.path().join(format!("{}.lock", path_key("a")));
        let old_handle = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        drop(lock);
        assert!(verify_lock_file(&old_handle, &lock_path).is_err());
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
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(acquire(dir.path(), "a", &info("a")).is_ok());
    }

    #[test]
    fn sweep_removes_unheld_pair_and_leaves_held_pair() {
        let dir = tempdir().unwrap();
        let stale_key = path_key("stale");
        fs::write(dir.path().join(format!("{stale_key}.lock")), []).unwrap();
        fs::write(dir.path().join(format!("{stale_key}.json")), "{}").unwrap();
        let held = acquire(dir.path(), "held", &info("held")).unwrap();
        let held_key = path_key("held");
        let held_lock_path = dir.path().join(format!("{held_key}.lock"));
        let held_holder_path = dir.path().join(format!("{held_key}.json"));

        sweep_stale(dir.path());

        assert!(!dir.path().join(format!("{stale_key}.lock")).exists());
        assert!(!dir.path().join(format!("{stale_key}.json")).exists());
        assert!(held_lock_path.exists());
        assert!(held_holder_path.exists());
        drop(held);
    }

    #[test]
    fn sweep_removes_orphan_and_expired_artifacts() {
        use std::fs::FileTimes;

        let dir = tempdir().unwrap();
        let orphan = dir.path().join("orphan.json");
        let stale_focus = dir.path().join("stale.focus");
        let corrupt_focus = dir.path().join("corrupt.focus");
        let fresh_focus = dir.path().join("fresh.focus");
        let old_temp = dir.path().join("old.tmp");
        fs::write(&orphan, "{}").unwrap();
        fs::write(
            &stale_focus,
            r#"{"requesterPid":1,"nonce":"x","requestedAtMs":1,"schemaVersion":1}"#,
        )
        .unwrap();
        fs::write(&corrupt_focus, "{").unwrap();
        fs::write(
            &fresh_focus,
            r#"{"requesterPid":1,"nonce":"x","requestedAtMs":1,"schemaVersion":1}"#,
        )
        .unwrap();
        fs::write(&old_temp, "").unwrap();

        let old_time = SystemTime::now() - Duration::from_secs(120);
        for path in [&stale_focus, &old_temp] {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(old_time))
                .unwrap();
        }

        sweep_stale(dir.path());

        assert!(!orphan.exists());
        assert!(!stale_focus.exists());
        assert!(!corrupt_focus.exists());
        assert!(fresh_focus.exists());
        assert!(!old_temp.exists());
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
