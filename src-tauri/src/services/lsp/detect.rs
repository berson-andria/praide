//! Is a registered server runnable on this machine? Looks it up on PATH and in Praide's own install
//! folder and, where the registry asks, runs a PATH program once with its "print version" arguments
//! to catch stubs. Nothing is started for real and nothing is installed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::install;
use super::registry::ServerDef;

/// Windows runs these without being asked, in this order. Elsewhere the bare name is the program.
#[cfg(windows)]
pub(crate) const EXTENSIONS: &[&str] = &[".exe", ".com", ".cmd", ".bat"];
#[cfg(not(windows))]
pub(crate) const EXTENSIONS: &[&str] = &[""];

const VERIFY_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    /// Found on the user's PATH.
    Path,
    /// Installed by Praide into its own folder.
    Managed,
}

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Availability {
    /// `command` is the absolute path to run.
    Available {
        command: String,
        source: Source,
    },
    Missing,
    /// Found on PATH, but running it with its verify arguments failed.
    Broken {
        command: String,
        reason: String,
    },
}

/// `use_path`: whether programs on the user's PATH count. A working PATH program wins over Praide's
/// own install (the user's toolchain usually matches their project); a broken one is skipped.
/// `root` is Praide's language-server folder in app data.
pub fn check(def: &ServerDef, root: &Path, use_path: bool) -> Availability {
    let mut broken = None;
    if use_path {
        if let Some(path) = find_on_path(&def.command) {
            let command = path.to_string_lossy().into_owned();
            match def.verify_args.as_ref().map(|args| works(&path, args)) {
                Some(Err(reason)) => broken = Some((command, reason)),
                _ => {
                    return Availability::Available {
                        command,
                        source: Source::Path,
                    }
                }
            }
        }
    }
    if let Some(path) = install::managed_command(def, root) {
        return Availability::Available {
            command: path.to_string_lossy().into_owned(),
            source: Source::Managed,
        };
    }
    match broken {
        Some((command, reason)) => Availability::Broken { command, reason },
        None => Availability::Missing,
    }
}

/// The absolute path of `command` on PATH. Read from this process's PATH, so a change made after
/// the app started is not seen until the app restarts.
pub fn find_on_path(command: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    find_in(command, std::env::split_paths(&path), EXTENSIONS)
}

pub(crate) fn find_in(
    command: &str,
    dirs: impl IntoIterator<Item = PathBuf>,
    extensions: &[&str],
) -> Option<PathBuf> {
    for dir in dirs {
        // An empty or relative entry means "the current folder": never run a program planted in a project.
        if !dir.is_absolute() {
            continue;
        }
        for ext in extensions {
            let candidate = dir.join(format!("{command}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Runs `path args` and expects a quick success. A program that is still running after the timeout
/// counts as working: it started, it just ignored the arguments.
fn works(path: &Path, args: &[String]) -> Result<(), String> {
    let mut cmd = Command::new(path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("exited with {status}")),
            Ok(None) if started.elapsed() >= VERIFY_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_directory_wins_over_a_better_extension() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("tool.cmd"), "").unwrap();
        std::fs::write(b.path().join("tool.exe"), "").unwrap();
        let dirs = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        assert_eq!(
            find_in("tool", dirs, &[".exe", ".cmd"]),
            Some(a.path().join("tool.cmd"))
        );
    }

    #[test]
    fn extensions_are_tried_in_order() {
        let a = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("tool.cmd"), "").unwrap();
        std::fs::write(a.path().join("tool.exe"), "").unwrap();
        let found = find_in("tool", vec![a.path().to_path_buf()], &[".exe", ".cmd"]);
        assert_eq!(found, Some(a.path().join("tool.exe")));
    }

    #[test]
    fn missing_and_relative_entries_find_nothing() {
        let a = tempfile::tempdir().unwrap();
        assert_eq!(find_in("tool", vec![a.path().to_path_buf()], &[""]), None);
        assert_eq!(
            find_in("tool", vec![PathBuf::new(), PathBuf::from("rel")], &[""]),
            None
        );
    }

    #[test]
    fn works_separates_a_good_program_from_a_failing_one() {
        let Some(cargo) = std::env::var_os("CARGO") else {
            return;
        };
        let cargo = PathBuf::from(cargo);
        assert!(works(&cargo, &["--version".to_string()]).is_ok());
        assert!(works(&cargo, &["--definitely-not-an-option".to_string()]).is_err());
    }
}
