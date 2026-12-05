use super::project_lock::{self, Probe};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOutcome {
    Focused,
    NotHeld,
    Unresponsive,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FocusRequest {
    requester_pid: u32,
    nonce: String,
    requested_at_ms: u64,
    schema_version: u32,
}

pub fn request_focus(
    locks_dir: &Path,
    canonical_path: &str,
    timeout: Duration,
    allow_foreground: impl FnOnce(u32),
) -> FocusOutcome {
    let held = match project_lock::probe(locks_dir, canonical_path) {
        Ok(Probe::Held(info)) => info,
        Ok(Probe::Free) | Err(_) => return FocusOutcome::NotHeld,
    };
    if let Some(info) = held.as_ref() {
        allow_foreground(info.pid);
    }
    let key = project_lock::path_key(canonical_path);
    let path = locks_dir.join(format!("{key}.focus"));
    let nonce = uuid::Uuid::new_v4().to_string();
    let request = FocusRequest {
        requester_pid: std::process::id(),
        nonce: nonce.clone(),
        requested_at_ms: now_ms(),
        schema_version: 1,
    };
    let Ok(bytes) = serde_json::to_vec(&request) else {
        return FocusOutcome::Unresponsive;
    };
    let temp = locks_dir.join(format!("{key}.{nonce}.tmp"));
    for attempt in 0..2 {
        if fs::write(&temp, &bytes).is_ok() && fs::rename(&temp, &path).is_ok() {
            break;
        }
        let _ = fs::remove_file(&temp);
        if attempt == 1 {
            return FocusOutcome::Unresponsive;
        }
        thread::sleep(Duration::from_millis(25));
    }
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if !path.exists() {
            return FocusOutcome::Focused;
        }
        thread::sleep(Duration::from_millis(25));
    }
    if read_request(&path).is_some_and(|current| current.nonce == nonce) {
        let _ = fs::remove_file(path);
    }
    FocusOutcome::Unresponsive
}

pub struct ListenerHandle {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

#[cfg(test)]
impl ListenerHandle {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ListenerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn spawn_focus_listener(
    locks_dir: PathBuf,
    current_key: impl Fn() -> Option<String> + Send + 'static,
    on_focus: impl Fn() + Send + 'static,
) -> ListenerHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let thread = thread::spawn(move || {
        while !thread_stop.load(Ordering::Acquire) {
            if let Some(key) = current_key() {
                let path = locks_dir.join(format!("{key}.focus"));
                if path.exists() {
                    match read_request(&path) {
                        Some(request)
                            if request.schema_version == 1
                                && now_ms().saturating_sub(request.requested_at_ms) < 10_000 =>
                        {
                            on_focus();
                            let _ = fs::remove_file(path);
                        }
                        _ => {
                            let _ = fs::remove_file(path);
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(250));
        }
    });
    ListenerHandle {
        stop,
        thread: Some(thread),
    }
}

fn read_request(path: &Path) -> Option<FocusRequest> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub(super) fn is_valid_request(path: &Path) -> bool {
    read_request(path).is_some_and(|request| request.schema_version == 1)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::project_lock::{acquire, LockInfo};
    use std::sync::atomic::AtomicUsize;
    use tempfile::tempdir;

    fn lock_info(path: &str) -> LockInfo {
        LockInfo {
            pid: 4242,
            window_label: "main".into(),
            path: path.into(),
            schema_version: 1,
        }
    }

    #[test]
    fn request_focus_reports_not_held_without_focus_file() {
        let dir = tempdir().unwrap();
        assert_eq!(
            request_focus(dir.path(), "free", Duration::from_millis(200), |_| panic!()),
            FocusOutcome::NotHeld
        );
        assert!(!dir
            .path()
            .join(format!("{}.focus", project_lock::path_key("free")))
            .exists());
    }

    #[test]
    fn request_focus_is_acknowledged_by_listener_and_allows_holder_foreground() {
        let dir = tempdir().unwrap();
        let key = project_lock::path_key("held");
        let _lock = acquire(dir.path(), "held", &lock_info("held")).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let listener = spawn_focus_listener(
            dir.path().to_path_buf(),
            move || Some(key.clone()),
            move || {
                count.fetch_add(1, Ordering::SeqCst);
            },
        );
        let allowed = Arc::new(AtomicUsize::new(0));
        let allowed_call = allowed.clone();
        assert_eq!(
            request_focus(dir.path(), "held", Duration::from_secs(2), move |pid| {
                assert_eq!(pid, 4242);
                allowed_call.fetch_add(1, Ordering::SeqCst);
            }),
            FocusOutcome::Focused
        );
        assert_eq!(allowed.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        listener.stop();
    }

    #[test]
    fn request_focus_times_out_and_removes_its_request() {
        let dir = tempdir().unwrap();
        let _lock = acquire(dir.path(), "held", &lock_info("held")).unwrap();
        assert_eq!(
            request_focus(dir.path(), "held", Duration::from_millis(200), |_| {}),
            FocusOutcome::Unresponsive
        );
        assert!(!dir
            .path()
            .join(format!("{}.focus", project_lock::path_key("held")))
            .exists());
    }

    fn write_request(path: &Path, requested_at_ms: u64) {
        let request = FocusRequest {
            requester_pid: 1,
            nonce: "test".into(),
            requested_at_ms,
            schema_version: 1,
        };
        fs::write(path, serde_json::to_vec(&request).unwrap()).unwrap();
    }

    #[test]
    fn listener_discards_old_and_corrupt_requests() {
        let dir = tempdir().unwrap();
        let key = project_lock::path_key("held");
        let path = dir.path().join(format!("{key}.focus"));
        write_request(&path, now_ms().saturating_sub(10_001));
        let listener = spawn_focus_listener(
            dir.path().to_path_buf(),
            move || Some(key.clone()),
            || panic!("stale request focused"),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while path.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!path.exists());
        fs::write(&path, "{").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while path.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!path.exists());
        listener.stop();
    }

    #[test]
    fn listener_leaves_requests_for_other_keys_and_stops() {
        let dir = tempdir().unwrap();
        let other = dir
            .path()
            .join(format!("{}.focus", project_lock::path_key("other")));
        write_request(&other, now_ms());
        let listener = spawn_focus_listener(
            dir.path().to_path_buf(),
            || Some(project_lock::path_key("current")),
            || panic!("wrong key focused"),
        );
        thread::sleep(Duration::from_millis(300));
        assert!(other.exists());
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            listener.stop();
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(1))
            .expect("listener did not stop within one second");
        assert!(other.exists());
    }

    #[test]
    fn missing_sidecar_does_not_call_allow_foreground() {
        let dir = tempdir().unwrap();
        let _lock = acquire(dir.path(), "held", &lock_info("held")).unwrap();
        fs::remove_file(
            dir.path()
                .join(format!("{}.json", project_lock::path_key("held"))),
        )
        .unwrap();
        assert_eq!(
            request_focus(dir.path(), "held", Duration::from_millis(200), |_| panic!(
                "no holder pid"
            )),
            FocusOutcome::Unresponsive
        );
    }
}
