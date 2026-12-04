//! Installs a registered language server into Praide's own folder (`<root>/<id>/<version>/`).
//! No Tauri in here: the caller passes the folder, a cancel flag and a progress callback.
//!
//! An install is "complete" only when its folder holds the `MARKER` file, which is written last.
//! A crash, a cancel or a failure never leaves a folder that looks installed: unmarked folders are
//! ignored by detection and deleted by the next install.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::detect::{find_in, find_on_path, EXTENSIONS};
use super::registry::{
    parse_version, platform_key, Archive, DownloadAsset, Install, NpmPackage, ServerDef, UvInstall,
};

/// Written last into an install folder; its presence is what "installed" means.
pub const MARKER: &str = ".praide-installed";
/// What `lsp_install` returns as its error when the user cancelled.
pub const CANCELLED: &str = "cancelled";

const MAX_DOWNLOAD_BYTES: u64 = 1 << 30;
const MAX_UNPACKED_BYTES: u64 = 1 << 30;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(900);
const TAIL_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Preparing,
    Downloading,
    Verifying,
    Extracting,
    /// A package manager is working; there is no byte count.
    Installing,
    Done,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub phase: Phase,
    pub done: u64,
    pub total: Option<u64>,
    pub message: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InstallError {
    Cancelled,
    Failed(String),
}

impl InstallError {
    /// The error string sent to the frontend.
    pub fn into_message(self) -> String {
        match self {
            InstallError::Cancelled => CANCELLED.to_string(),
            InstallError::Failed(message) => message,
        }
    }
}

fn fail(message: impl Into<String>) -> InstallError {
    InstallError::Failed(message.into())
}

fn progress(phase: Phase, done: u64, total: Option<u64>, message: impl Into<String>) -> Progress {
    Progress {
        phase,
        done,
        total,
        message: message.into(),
    }
}

#[derive(Debug)]
pub struct Installed {
    #[cfg_attr(not(test), allow(dead_code))]
    pub version: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub command: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marker {
    version: String,
    installed_at: u64,
}

// ───────────────────────── what is installed ─────────────────────────

/// The program of a complete install, if there is one. A folder of the registry's pinned version wins;
/// otherwise the most recently installed one (an older install keeps working after an app update).
pub fn managed_command(def: &ServerDef, root: &Path) -> Option<PathBuf> {
    let install = def.install.as_ref()?;
    let (dir, _) = best_install(&root.join(&def.id), install.dir_version())?;
    binary_in(&dir, install)
}

fn best_install(server_dir: &Path, pinned: &str) -> Option<(PathBuf, Marker)> {
    complete_installs(server_dir)
        .into_iter()
        .max_by_key(|(_, marker)| (marker.version == pinned, marker.installed_at))
}

fn complete_installs(server_dir: &Path) -> Vec<(PathBuf, Marker)> {
    let Ok(entries) = fs::read_dir(server_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let text = fs::read_to_string(dir.join(MARKER)).ok()?;
            let marker: Marker = serde_json::from_str(&text).ok()?;
            Some((dir, marker))
        })
        .collect()
}

fn binary_in(dir: &Path, install: &Install) -> Option<PathBuf> {
    match install {
        Install::Download(d) => {
            let path = dir.join(d.platforms.get(&platform_key())?.file_name());
            path.is_file().then_some(path)
        }
        Install::Npm(n) => find_in(&n.bin, [dir.join("node_modules").join(".bin")], EXTENSIONS),
        Install::Uv(u) => find_in(&u.bin, [dir.join("bin")], EXTENSIONS),
    }
}

/// Removes everything Praide installed for one server.
pub fn uninstall(root: &Path, id: &str) -> Result<(), String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!("invalid language server id '{id}'"));
    }
    let dir = root.join(id);
    if !dir.exists() {
        return Ok(());
    }
    fs::remove_dir_all(&dir).map_err(|e| {
        format!(
            "could not remove {}: {e}. Close the files that use this language server and try again.",
            dir.display()
        )
    })
}

// ───────────────────────── installing ─────────────────────────

/// Installs `def` under `root`. Blocking: call it from a worker thread. `cancel` is polled; `report`
/// is called often (downloads are throttled to about ten calls a second).
pub fn install(
    def: &ServerDef,
    root: &Path,
    cancel: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<Installed, InstallError> {
    let Some(method) = def.install.as_ref() else {
        return Err(fail(format!(
            "{} has no automatic install. Install it by hand: {}",
            def.name, def.install_hint
        )));
    };
    let version = method.dir_version().to_string();
    let server_dir = root.join(&def.id);
    let dir = server_dir.join(&version);

    // Already there and working: nothing to do.
    if let Some((best, marker)) = best_install(&server_dir, &version) {
        if best == dir {
            if let Some(command) = binary_in(&best, method) {
                report(progress(Phase::Done, 0, None, "Already installed"));
                return Ok(Installed {
                    version: marker.version,
                    command,
                });
            }
        }
    }

    check_cancel(cancel)?;
    remove_incomplete(&server_dir);
    if dir.exists() {
        // complete but its program is gone: start over
        fs::remove_dir_all(&dir)
            .map_err(|e| fail(format!("could not clear {}: {e}", dir.display())))?;
    }
    fs::create_dir_all(&dir)
        .map_err(|e| fail(format!("could not create {}: {e}", dir.display())))?;
    report(progress(
        Phase::Preparing,
        0,
        None,
        format!("Installing {}", def.name),
    ));

    match run(def, method, &dir, cancel, report).and_then(|()| finish(method, &dir, &version)) {
        Ok(command) => {
            remove_other_versions(&server_dir, &version);
            report(progress(Phase::Done, 0, None, "Installed"));
            Ok(Installed { version, command })
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&dir);
            Err(error)
        }
    }
}

fn run(
    def: &ServerDef,
    method: &Install,
    dir: &Path,
    cancel: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<(), InstallError> {
    match method {
        Install::Download(d) => run_download(def, &d.platforms, dir, cancel, report),
        Install::Npm(n) => run_npm(def, &n.packages, n.min_node.as_deref(), dir, cancel, report),
        Install::Uv(u) => run_uv(def, u, dir, cancel, report),
    }
}

/// The program must exist; then the marker makes the install count.
fn finish(method: &Install, dir: &Path, version: &str) -> Result<PathBuf, InstallError> {
    let Some(command) = binary_in(dir, method) else {
        return Err(fail(
            "the install finished, but the language server program was not found in it",
        ));
    };
    let marker = Marker {
        version: version.to_string(),
        installed_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    };
    let text = serde_json::to_string(&marker).map_err(|e| fail(e.to_string()))?;
    fs::write(dir.join(MARKER), text)
        .map_err(|e| fail(format!("could not finish the install: {e}")))?;
    Ok(command)
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), InstallError> {
    if cancel.load(Ordering::SeqCst) {
        Err(InstallError::Cancelled)
    } else {
        Ok(())
    }
}

fn remove_incomplete(server_dir: &Path) {
    let Ok(entries) = fs::read_dir(server_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if dir.is_dir() && !dir.join(MARKER).is_file() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

fn remove_other_versions(server_dir: &Path, keep: &str) {
    for (dir, marker) in complete_installs(server_dir) {
        if marker.version != keep {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

// ───────────────────────── download ─────────────────────────

fn run_download(
    def: &ServerDef,
    platforms: &BTreeMap<String, DownloadAsset>,
    dir: &Path,
    cancel: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<(), InstallError> {
    let key = platform_key();
    let Some(asset) = platforms.get(&key) else {
        return Err(fail(format!(
            "{} has no automatic install for {key}. Install it by hand: {}",
            def.name, def.install_hint
        )));
    };
    let archive = dir.join(".download");
    download(asset, &archive, cancel, report)?;

    report(progress(
        Phase::Extracting,
        0,
        None,
        format!("Extracting {}", asset.file_name()),
    ));
    check_cancel(cancel)?;
    match asset.archive {
        Archive::Zip => extract_zip_entry(&archive, &asset.bin, &dir.join(asset.file_name()))?,
    }
    let _ = fs::remove_file(&archive);
    Ok(())
}

/// Streams the asset to `dest`, hashing as it goes, and refuses it unless the checksum matches.
fn download(
    asset: &DownloadAsset,
    dest: &Path,
    cancel: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<(), InstallError> {
    report(progress(Phase::Downloading, 0, None, "Connecting…"));
    // Trust the operating system's certificates, not a bundled list: corporate proxies and antivirus
    // tools that inspect HTTPS install their own certificate there.
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .tls_config(tls)
        .build()
        .into();
    let response = agent
        .get(&asset.url)
        .call()
        .map_err(|e| fail(format!("could not download {}: {e}", asset.file_name())))?;
    let total = response.body().content_length();
    let mut reader = response.into_body().into_reader();

    let mut file =
        File::create(dest).map_err(|e| fail(format!("could not write the download: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    let mut last_report: Option<Instant> = None;
    loop {
        check_cancel(cancel)?;
        let n = reader
            .read(&mut buffer)
            .map_err(|e| fail(format!("the download was interrupted: {e}")))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done > MAX_DOWNLOAD_BYTES {
            return Err(fail("the download is larger than expected and was stopped"));
        }
        hasher.update(&buffer[..n]);
        file.write_all(&buffer[..n])
            .map_err(|e| fail(format!("could not write the download: {e}")))?;
        if last_report.map_or(true, |t| t.elapsed() >= Duration::from_millis(100)) {
            report(progress(
                Phase::Downloading,
                done,
                total,
                format!("Downloading {}", asset.file_name()),
            ));
            last_report = Some(Instant::now());
        }
    }
    file.flush()
        .map_err(|e| fail(format!("could not write the download: {e}")))?;
    drop(file);
    report(progress(
        Phase::Downloading,
        done,
        total.or(Some(done)),
        format!("Downloaded {}", asset.file_name()),
    ));

    report(progress(
        Phase::Verifying,
        0,
        None,
        "Verifying the download",
    ));
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(&asset.sha256) {
        return Err(fail(format!(
            "the downloaded file does not match its expected checksum (expected {}, got {actual}); nothing was installed",
            asset.sha256
        )));
    }
    Ok(())
}

/// Extracts exactly one entry, under a name chosen by us, so an archive cannot write anywhere else.
fn extract_zip_entry(archive: &Path, entry: &str, dest: &Path) -> Result<(), InstallError> {
    let file =
        File::open(archive).map_err(|e| fail(format!("could not read the download: {e}")))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| fail(format!("the download is not a valid zip file: {e}")))?;
    let mut item = zip
        .by_name(entry)
        .map_err(|_| fail(format!("'{entry}' was not found in the downloaded archive")))?;
    if !item.is_file() {
        return Err(fail(format!(
            "'{entry}' in the downloaded archive is not a file"
        )));
    }
    if item.size() > MAX_UNPACKED_BYTES {
        return Err(fail(format!(
            "'{entry}' in the downloaded archive is larger than expected"
        )));
    }
    let mut out =
        File::create(dest).map_err(|e| fail(format!("could not write {}: {e}", dest.display())))?;
    let copied = std::io::copy(&mut (&mut item).take(MAX_UNPACKED_BYTES + 1), &mut out)
        .map_err(|e| fail(format!("could not extract '{entry}': {e}")))?;
    if copied > MAX_UNPACKED_BYTES {
        return Err(fail(format!(
            "'{entry}' in the downloaded archive is larger than expected"
        )));
    }
    drop(out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dest, fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

// ───────────────────────── package managers ─────────────────────────

fn run_npm(
    def: &ServerDef,
    packages: &[NpmPackage],
    min_node: Option<&str>,
    dir: &Path,
    cancel: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<(), InstallError> {
    check_node(def, min_node)?;
    let Some(npm) = find_on_path("npm") else {
        return Err(fail(format!(
            "npm was not found on PATH. Install Node.js (it includes npm), or install {} by hand: {}",
            def.name, def.install_hint
        )));
    };
    report(progress(
        Phase::Installing,
        0,
        None,
        "Installing with npm (this can take a minute)…",
    ));
    let mut cmd = Command::new(npm);
    cmd.args(["install", "--prefix"]).arg(dir).args([
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
        "--no-package-lock",
        "--loglevel=error",
    ]);
    for package in packages {
        cmd.arg(format!("{}@{}", package.name, package.version));
    }
    cmd.env("npm_config_update_notifier", "false");
    run_tool(cmd, "npm", cancel)
}

fn run_uv(
    def: &ServerDef,
    uv_install: &UvInstall,
    dir: &Path,
    cancel: &AtomicBool,
    report: &dyn Fn(Progress),
) -> Result<(), InstallError> {
    let Some(uv) = find_on_path("uv") else {
        return Err(fail(format!(
            "uv was not found on PATH. Install uv (workflows need it too), or install {} by hand: {}",
            def.name, def.install_hint
        )));
    };
    report(progress(
        Phase::Installing,
        0,
        None,
        "Installing with uv (this can take a minute)…",
    ));
    let mut cmd = Command::new(uv);
    let extras = if uv_install.extras.is_empty() {
        String::new()
    } else {
        format!("[{}]", uv_install.extras.join(","))
    };
    cmd.args(["tool", "install"])
        .arg(format!(
            "{}{extras}=={}",
            uv_install.package, uv_install.version
        ))
        .env("UV_TOOL_DIR", dir.join("tool"))
        .env("UV_TOOL_BIN_DIR", dir.join("bin"));
    run_tool(cmd, "uv", cancel)
}

/// Node must be on PATH, and recent enough when the server says so (npm only warns about this).
fn check_node(def: &ServerDef, min: Option<&str>) -> Result<(), InstallError> {
    let by_hand = format!(
        "Install Node.js, or install {} by hand: {}",
        def.name, def.install_hint
    );
    let Some(node) = find_on_path("node") else {
        return Err(fail(format!("Node.js was not found on PATH. {by_hand}")));
    };
    let Some(min) = min.and_then(parse_version) else {
        return Ok(());
    };
    let mut cmd = Command::new(node);
    cmd.arg("--version").stdin(Stdio::null());
    hide_window(&mut cmd);
    let output = cmd
        .output()
        .map_err(|e| fail(format!("could not run Node.js: {e}. {by_hand}")))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let Some(found) = parse_version(&text) else {
        return Err(fail(format!(
            "could not read the Node.js version ('{text}'). {by_hand}"
        )));
    };
    if found < min {
        return Err(fail(format!(
            "{} needs Node.js {}.{}.{} or newer, but Node.js {text} was found. Update Node.js, or install {} by hand: {}",
            def.name, min.0, min.1, min.2, def.name, def.install_hint
        )));
    }
    Ok(())
}

/// Runs a package manager to completion, polling the cancel flag. On cancel the whole process tree is stopped.
fn run_tool(mut cmd: Command, what: &str, cancel: &AtomicBool) -> Result<(), InstallError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| fail(format!("could not start {what}: {e}")))?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        return Err(fail(format!("could not read the output of {what}")));
    };
    let out = tail(stdout);
    let err = tail(stderr);

    let started = Instant::now();
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            // The readers are left to finish by themselves: a grandchild may still hold the pipes.
            kill_tree(&mut child);
            let _ = child.wait();
            return Err(InstallError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= PROCESS_TIMEOUT => {
                kill_tree(&mut child);
                let _ = child.wait();
                return Err(fail(format!("{what} took too long and was stopped")));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(fail(format!("could not wait for {what}: {e}"))),
        }
    };

    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let detail = if err.trim().is_empty() { out } else { err };
    Err(fail(format!(
        "{what} failed ({status}): {}",
        last_lines(&detail, 12)
    )))
}

/// Reads a pipe to the end on its own thread, keeping only the last few kilobytes.
fn tail(mut reader: impl Read + Send + 'static) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut kept: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    kept.extend_from_slice(&chunk[..n]);
                    if kept.len() > TAIL_BYTES {
                        let cut = kept.len() - TAIL_BYTES;
                        kept.drain(..cut);
                    }
                }
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// `npm` and `uv` start children of their own; on Windows `taskkill /T` stops the whole tree.
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let taskkill = Path::new(&system_root)
            .join("System32")
            .join("taskkill.exe");
        let _ = Command::new(taskkill)
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    let _ = child.kill();
}

#[cfg(test)]
mod tests {
    use super::super::registry::DownloadInstall;
    use super::*;
    use std::io::Cursor;
    use std::net::TcpListener;
    use std::sync::Mutex;

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buffer = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buffer);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        buffer.into_inner()
    }

    fn sha256(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    /// A local server that answers every request with `body`. Returns its URL.
    fn serve(body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        format!("http://127.0.0.1:{port}/tool.zip")
    }

    /// Built from JSON so the test URL may be http (the registry would refuse it).
    fn download_def(url: &str, sha: &str, bin: &str) -> ServerDef {
        let json = format!(
            r#"{{"id":"tool","name":"Tool","languages":["x"],"priority":1,"command":"tool","installHint":"by hand",
            "install":{{"method":"download","version":"1.0.0","platforms":{{"{key}":{{"url":"{url}","sha256":"{sha}","archive":"zip","bin":"{bin}"}}}}}}}}"#,
            key = platform_key()
        );
        serde_json::from_str(&json).unwrap()
    }

    fn uv_def(version: &str) -> ServerDef {
        let json = format!(
            r#"{{"id":"pyx","name":"Pyx","languages":["x"],"priority":1,"command":"pyx","installHint":"by hand",
            "install":{{"method":"uv","package":"pyx","version":"{version}","bin":"pyx"}}}}"#
        );
        serde_json::from_str(&json).unwrap()
    }

    fn run_install(def: &ServerDef, root: &Path) -> (Result<Installed, InstallError>, Vec<Phase>) {
        let phases = Mutex::new(Vec::new());
        let cancel = AtomicBool::new(false);
        let result = install(def, root, &cancel, &|p| {
            let mut seen = phases.lock().unwrap();
            if seen.last() != Some(&p.phase) {
                seen.push(p.phase);
            }
        });
        (result, phases.into_inner().unwrap())
    }

    #[test]
    fn a_download_is_verified_extracted_and_marked_complete() {
        let zip = make_zip(&[("bin/tool", b"program"), ("other.txt", b"ignored")]);
        let def = download_def(&serve(zip.clone()), &sha256(&zip), "bin/tool");
        let root = tempfile::tempdir().unwrap();

        let (result, phases) = run_install(&def, root.path());
        let installed = result.unwrap();
        assert_eq!(installed.version, "1.0.0");
        assert_eq!(fs::read(&installed.command).unwrap(), b"program");
        assert_eq!(installed.command, root.path().join("tool/1.0.0/tool"));
        assert!(root.path().join("tool/1.0.0").join(MARKER).is_file());
        assert!(
            !root.path().join("tool/1.0.0/.download").exists(),
            "the archive is deleted"
        );
        assert!(
            !root.path().join("tool/1.0.0/other.txt").exists(),
            "only the program is extracted"
        );
        assert_eq!(managed_command(&def, root.path()), Some(installed.command));
        assert_eq!(
            phases,
            [
                Phase::Preparing,
                Phase::Downloading,
                Phase::Verifying,
                Phase::Extracting,
                Phase::Done
            ]
        );

        // Installing again needs no network: point the url at nothing.
        let offline = download_def("http://127.0.0.1:1/none.zip", &sha256(&zip), "bin/tool");
        assert!(run_install(&offline, root.path()).0.is_ok());
    }

    #[test]
    fn a_wrong_checksum_installs_nothing() {
        let zip = make_zip(&[("tool", b"program")]);
        let def = download_def(&serve(zip), &"0".repeat(64), "tool");
        let root = tempfile::tempdir().unwrap();
        let (result, _) = run_install(&def, root.path());
        match result {
            Err(InstallError::Failed(message)) => {
                assert!(message.contains("checksum"), "{message}")
            }
            other => panic!("expected a checksum failure, got {other:?}"),
        }
        assert!(!root.path().join("tool/1.0.0").exists());
        assert_eq!(managed_command(&def, root.path()), None);
    }

    #[test]
    fn a_missing_entry_in_the_archive_fails_cleanly() {
        let zip = make_zip(&[("something-else", b"x")]);
        let def = download_def(&serve(zip.clone()), &sha256(&zip), "tool");
        let root = tempfile::tempdir().unwrap();
        match run_install(&def, root.path()).0 {
            Err(InstallError::Failed(message)) => {
                assert!(
                    message.contains("not found in the downloaded archive"),
                    "{message}"
                )
            }
            other => panic!("expected a failure, got {other:?}"),
        }
        assert!(!root.path().join("tool/1.0.0").exists());
    }

    #[test]
    fn cancelling_during_the_download_stops_and_cleans_up() {
        let zip = make_zip(&[("tool", b"program")]);
        let def = download_def(&serve(zip.clone()), &sha256(&zip), "tool");
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let result = install(&def, root.path(), &cancel, &|p| {
            if p.phase == Phase::Downloading {
                cancel.store(true, Ordering::SeqCst);
            }
        });
        assert_eq!(result.unwrap_err(), InstallError::Cancelled);
        assert!(!root.path().join("tool/1.0.0").exists());
    }

    #[test]
    fn a_program_without_a_download_for_this_platform_says_so() {
        let json = r#"{"id":"tool","name":"Tool","languages":["x"],"priority":1,"command":"tool","installHint":"by hand",
            "install":{"method":"download","version":"1","platforms":{"plan9-mips":{"url":"https://x/a.zip","sha256":"aa","archive":"zip","bin":"a"}}}}"#;
        let def: ServerDef = serde_json::from_str(json).unwrap();
        let root = tempfile::tempdir().unwrap();
        match run_install(&def, root.path()).0 {
            Err(InstallError::Failed(message)) => assert!(message.contains("by hand"), "{message}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn fake_install(root: &Path, id: &str, version: &str, installed_at: u64, bin: &str) {
        let dir = root.join(id).join(version);
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(dir.join("bin").join(bin), "").unwrap();
        let marker = Marker {
            version: version.to_string(),
            installed_at,
        };
        fs::write(dir.join(MARKER), serde_json::to_string(&marker).unwrap()).unwrap();
    }

    #[test]
    fn the_pinned_version_wins_then_the_newest() {
        let root = tempfile::tempdir().unwrap();
        let bin = format!("pyx{}", EXTENSIONS[0]);
        fake_install(root.path(), "pyx", "1.0.0", 5, &bin);
        fake_install(root.path(), "pyx", "1.5.0", 9, &bin);
        let def = uv_def("2.0.0");
        assert_eq!(
            managed_command(&def, root.path()),
            Some(root.path().join("pyx/1.5.0/bin").join(&bin))
        );

        fake_install(root.path(), "pyx", "2.0.0", 1, &bin);
        assert_eq!(
            managed_command(&def, root.path()),
            Some(root.path().join("pyx/2.0.0/bin").join(&bin))
        );
    }

    #[test]
    fn a_folder_without_the_marker_is_not_an_install() {
        let root = tempfile::tempdir().unwrap();
        let bin = format!("pyx{}", EXTENSIONS[0]);
        fake_install(root.path(), "pyx", "2.0.0", 1, &bin);
        fs::remove_file(root.path().join("pyx/2.0.0").join(MARKER)).unwrap();
        assert_eq!(managed_command(&uv_def("2.0.0"), root.path()), None);
    }

    #[test]
    fn an_install_clears_leftovers_and_older_versions() {
        let zip = make_zip(&[("tool", b"program")]);
        let def = download_def(&serve(zip.clone()), &sha256(&zip), "tool");
        let root = tempfile::tempdir().unwrap();
        // a crashed earlier attempt (no marker) and an older complete install
        fs::create_dir_all(root.path().join("tool/0.9.0")).unwrap();
        fs::write(root.path().join("tool/0.9.0/partial"), "x").unwrap();
        fake_install(root.path(), "tool", "0.5.0", 1, "tool");

        run_install(&def, root.path()).0.unwrap();
        assert!(!root.path().join("tool/0.9.0").exists());
        assert!(!root.path().join("tool/0.5.0").exists());
        assert!(root.path().join("tool/1.0.0").join(MARKER).is_file());
    }

    #[test]
    fn uninstall_removes_the_folder_and_checks_the_id() {
        let root = tempfile::tempdir().unwrap();
        fake_install(root.path(), "pyx", "1.0.0", 1, "pyx");
        uninstall(root.path(), "pyx").unwrap();
        assert!(!root.path().join("pyx").exists());
        uninstall(root.path(), "pyx").unwrap(); // already gone is fine
        assert!(uninstall(root.path(), "../etc").is_err());
        assert!(uninstall(root.path(), "").is_err());
    }

    #[test]
    fn a_def_with_no_install_section_is_manual() {
        let json = r#"{"id":"tool","name":"Tool","languages":["x"],"priority":1,"command":"tool","installHint":"by hand"}"#;
        let def: ServerDef = serde_json::from_str(json).unwrap();
        let root = tempfile::tempdir().unwrap();
        match run_install(&def, root.path()).0 {
            Err(InstallError::Failed(message)) => assert!(message.contains("by hand"), "{message}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_tool_reports_its_error_output() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo boom >&2; exit 3"]);
        match run_tool(cmd, "tool", &AtomicBool::new(false)) {
            Err(InstallError::Failed(message)) => assert!(message.contains("boom"), "{message}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_stops_a_running_tool_quickly() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::SeqCst);
        });
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        let started = Instant::now();
        let result = run_tool(cmd, "sleep", &cancel);
        assert_eq!(result.unwrap_err(), InstallError::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    // ── real installs: need network and the tools. Run with `cargo test -- --ignored` ──

    /// The real rust-analyzer release from `servers.json`: download, checksum, extraction.
    #[test]
    #[ignore = "downloads about 18 MB from GitHub"]
    fn real_rust_analyzer_download() {
        let registry = super::super::registry::registry().unwrap();
        let def = registry.get("rust-analyzer").unwrap().clone();
        let Install::Download(download) = def.install.clone().unwrap() else {
            panic!()
        };
        // Use the Windows asset on any OS: the point is the real download, checksum and extraction.
        let mut here = BTreeMap::new();
        here.insert(platform_key(), download.platforms["windows-x86_64"].clone());
        let def = ServerDef {
            install: Some(Install::Download(DownloadInstall {
                version: download.version,
                platforms: here,
            })),
            ..def
        };
        let root = tempfile::tempdir().unwrap();
        let (result, phases) = run_install(&def, root.path());
        let installed = result.unwrap();
        assert!(fs::metadata(&installed.command).unwrap().len() > 30_000_000);
        assert!(phases.contains(&Phase::Verifying));
    }

    #[test]
    #[ignore = "needs uv on PATH and network"]
    fn real_uv_install_of_pylsp() {
        let registry = super::super::registry::registry().unwrap();
        let def = registry.get("pylsp").unwrap();
        let root = tempfile::tempdir().unwrap();
        let installed = run_install(def, root.path()).0.unwrap();
        let output = Command::new(&installed.command)
            .arg("--version")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Installs the registry entry named by `LSP_REAL_ID` for real, then runs it with `--version`
    /// when it has verify arguments. `LSP_REAL_ROOT` keeps the install in a folder you choose.
    #[test]
    #[ignore = "set LSP_REAL_ID; needs network and the tool the method uses"]
    fn real_install_of_the_server_named_by_the_environment() {
        let Ok(id) = std::env::var("LSP_REAL_ID") else {
            panic!("set LSP_REAL_ID to a registry id")
        };
        let registry = super::super::registry::registry().unwrap();
        let def = registry.get(&id).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = std::env::var_os("LSP_REAL_ROOT")
            .map_or_else(|| temp.path().to_path_buf(), PathBuf::from);
        let (result, phases) = run_install(def, &root);
        let installed = result.unwrap();
        println!(
            "installed {} {} at {}; phases {phases:?}",
            def.id,
            installed.version,
            installed.command.display()
        );
        assert_eq!(managed_command(def, &root), Some(installed.command.clone()));
        if let Some(args) = &def.verify_args {
            let output = Command::new(&installed.command)
                .args(args)
                .output()
                .unwrap();
            println!("{}", String::from_utf8_lossy(&output.stdout));
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    #[ignore = "needs Node.js, npm and network"]
    fn real_npm_install_of_docker_langserver() {
        let registry = super::super::registry::registry().unwrap();
        let def = registry.get("docker-langserver").unwrap();
        let root = tempfile::tempdir().unwrap();
        let installed = run_install(def, root.path()).0.unwrap();
        assert!(installed.command.is_file(), "{:?}", installed.command);
        assert!(root
            .path()
            .join("docker-langserver/0.15.0/node_modules/.bin")
            .is_dir());
    }
}
