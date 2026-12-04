//! The registry of language servers Praide knows about (`servers.json`, embedded in the binary).
//! Adding a server is one JSON entry; several servers may serve the same language. An entry without
//! an `install` section is manual: it works when the program is already on PATH.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

const EMBEDDED: &str = include_str!("servers.json");
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerDef {
    pub id: String,
    pub name: String,
    /// Monaco language ids.
    pub languages: Vec<String>,
    /// Lower is tried first when the user has not chosen a server for a language.
    pub priority: u32,
    /// A bare program name, looked up on PATH. Never a path.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Arguments that make the program print its version and exit. Tells a working install from a
    /// stub on PATH (rustup ships a `rust-analyzer` proxy even when the component is missing).
    #[serde(default)]
    pub verify_args: Option<Vec<String>>,
    /// How to install it by hand.
    pub install_hint: String,
    #[serde(default)]
    pub homepage: Option<String>,
    /// How Praide can install it into its own folder. Absent: manual only.
    #[serde(default)]
    pub install: Option<Install>,
}

/// Every version is pinned. Nothing is ever fetched as "latest".
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "method", rename_all = "camelCase")]
pub enum Install {
    /// A release archive, checked against a SHA-256 before anything is extracted.
    Download(DownloadInstall),
    /// npm packages installed with `--prefix` into the server's own folder.
    Npm(NpmInstall),
    /// A Python package installed with `uv tool install` into the server's own folder.
    Uv(UvInstall),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DownloadInstall {
    pub version: String,
    /// Keyed by `<os>-<arch>`, for example `windows-x86_64` (see `platform_key`).
    pub platforms: BTreeMap<String, DownloadAsset>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NpmInstall {
    /// The first package is the server itself; the others are what it needs next to it.
    pub packages: Vec<NpmPackage>,
    /// The program the server provides.
    pub bin: String,
    /// The oldest Node.js that can run these packages (npm itself only warns about this).
    #[serde(default)]
    pub min_node: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UvInstall {
    pub package: String,
    pub version: String,
    /// Optional extras of the package, for example `["pyflakes"]` for `package[pyflakes]`.
    #[serde(default)]
    pub extras: Vec<String>,
    pub bin: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DownloadAsset {
    /// HTTPS only.
    pub url: String,
    /// Lowercase hex SHA-256 of the downloaded archive.
    pub sha256: String,
    pub archive: Archive,
    /// The path of the program inside the archive. Only this one file is extracted.
    pub bin: String,
}

impl DownloadAsset {
    /// The name the program gets in the install folder.
    pub fn file_name(&self) -> &str {
        self.bin.rsplit('/').next().unwrap_or(&self.bin)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Archive {
    Zip,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NpmPackage {
    pub name: String,
    pub version: String,
}

/// What the UI needs to know about an install, without its URLs.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallSummary {
    /// `download`, `npm` or `uv`.
    pub method: &'static str,
    /// The tool that must already be on the machine: `npm` or `uv`.
    pub requires: Option<&'static str>,
    pub version: String,
    pub min_node: Option<String>,
}

impl Install {
    /// The folder name of this install under the server's folder.
    pub fn dir_version(&self) -> &str {
        match self {
            Install::Download(d) => &d.version,
            Install::Uv(u) => &u.version,
            Install::Npm(n) => n.packages.first().map_or("", |p| p.version.as_str()),
        }
    }

    /// None when this machine has no way to install it (a download with no asset for this platform).
    pub fn summary(&self) -> Option<InstallSummary> {
        match self {
            Install::Download(d) => {
                d.platforms
                    .contains_key(&platform_key())
                    .then(|| InstallSummary {
                        method: "download",
                        requires: None,
                        version: d.version.clone(),
                        min_node: None,
                    })
            }
            Install::Npm(n) => Some(InstallSummary {
                method: "npm",
                requires: Some("npm"),
                version: self.dir_version().to_string(),
                min_node: n.min_node.clone(),
            }),
            Install::Uv(u) => Some(InstallSummary {
                method: "uv",
                requires: Some("uv"),
                version: u.version.clone(),
                min_node: None,
            }),
        }
    }
}

/// `<os>-<arch>` as in `windows-x86_64`, `linux-aarch64`, `macos-aarch64`.
pub fn platform_key() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RegistryFile {
    schema_version: u32,
    servers: Vec<ServerDef>,
}

#[derive(Debug)]
pub struct Registry {
    servers: Vec<ServerDef>,
}

impl Registry {
    pub fn parse(json: &str) -> Result<Self, String> {
        let file: RegistryFile =
            serde_json::from_str(json).map_err(|e| format!("lsp registry: {e}"))?;
        if file.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "lsp registry: unsupported schemaVersion {}",
                file.schema_version
            ));
        }
        {
            let mut seen = HashSet::new();
            for server in &file.servers {
                validate(server)?;
                if !seen.insert(server.id.as_str()) {
                    return Err(format!("lsp registry: duplicate id '{}'", server.id));
                }
            }
        }
        let mut servers = file.servers;
        servers.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
        Ok(Self { servers })
    }

    /// Every server, best first (priority, then id).
    pub fn servers(&self) -> &[ServerDef] {
        &self.servers
    }

    pub fn get(&self, id: &str) -> Option<&ServerDef> {
        self.servers.iter().find(|s| s.id == id)
    }
}

#[cfg(test)]
impl Registry {
    /// Servers for one Monaco language id, best first.
    pub fn for_language<'a>(
        &'a self,
        language: &'a str,
    ) -> impl Iterator<Item = &'a ServerDef> + 'a {
        self.servers
            .iter()
            .filter(move |s| s.languages.iter().any(|l| l == language))
    }
}

fn validate(s: &ServerDef) -> Result<(), String> {
    let id_ok = !s.id.is_empty()
        && s.id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !id_ok {
        return Err(format!("lsp registry: invalid id '{}'", s.id));
    }
    if s.name.trim().is_empty() {
        return Err(format!("lsp registry: '{}' has no name", s.id));
    }
    if s.languages.is_empty()
        || s.languages
            .iter()
            .any(|l| l.is_empty() || *l != l.to_ascii_lowercase())
    {
        return Err(format!("lsp registry: '{}' has invalid languages", s.id));
    }
    if !is_bare_name(&s.command) {
        return Err(format!(
            "lsp registry: '{}' command must be a bare program name",
            s.id
        ));
    }
    if let Some(install) = &s.install {
        validate_install(&s.id, install)?;
    }
    Ok(())
}

fn is_bare_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.contains(|c: char| c == '/' || c == '\\' || c.is_whitespace())
}

/// A version used as a folder name and as a command-line argument: no separators, never an option.
fn is_version(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
}

/// An npm or PyPI package name (npm scopes included). Never starts with `-`, so it cannot be an option.
fn is_package_name(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("..")
        && s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'@')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'@' | b'/'))
}

/// A package extra such as `pyflakes`.
fn is_extra(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// A path inside an archive: relative, forward slashes, no `..`.
fn is_archive_path(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('/')
        && !s.ends_with('/')
        && !s.contains(['\\', ':'])
        && s.split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// `22.22.2` -> (22, 22, 2). Missing minor or patch count as 0.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut parts = s.trim().trim_start_matches('v').split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    let patch = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    Some((major, minor, patch))
}

fn validate_install(id: &str, install: &Install) -> Result<(), String> {
    let bad = |what: String| Err(format!("lsp registry: '{id}' install: {what}"));
    match install {
        Install::Download(DownloadInstall { version, platforms }) => {
            if !is_version(version) {
                return bad(format!("invalid version '{version}'"));
            }
            if platforms.is_empty() {
                return bad("no platforms".into());
            }
            for (platform, asset) in platforms {
                if platform.is_empty()
                    || !platform.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'
                    })
                {
                    return bad(format!("invalid platform '{platform}'"));
                }
                if !asset.url.starts_with("https://") || asset.url.contains(char::is_whitespace) {
                    return bad(format!("{platform}: the url must be https"));
                }
                if asset.sha256.len() != 64
                    || !asset
                        .sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return bad(format!(
                        "{platform}: sha256 must be 64 lowercase hex digits"
                    ));
                }
                if !is_archive_path(&asset.bin) {
                    return bad(format!("{platform}: invalid bin '{}'", asset.bin));
                }
            }
        }
        Install::Npm(NpmInstall {
            packages,
            bin,
            min_node,
        }) => {
            if packages.is_empty() {
                return bad("no packages".into());
            }
            for p in packages {
                if !is_package_name(&p.name) || !is_version(&p.version) {
                    return bad(format!("invalid package {}@{}", p.name, p.version));
                }
            }
            if !is_bare_name(bin) {
                return bad(format!("invalid bin '{bin}'"));
            }
            if let Some(min) = min_node {
                if parse_version(min).is_none() {
                    return bad(format!("invalid minNode '{min}'"));
                }
            }
        }
        Install::Uv(UvInstall {
            package,
            version,
            extras,
            bin,
        }) => {
            if !is_package_name(package) || !is_version(version) {
                return bad(format!("invalid package {package}=={version}"));
            }
            if let Some(extra) = extras.iter().find(|e| !is_extra(e)) {
                return bad(format!("invalid extra '{extra}'"));
            }
            if !is_bare_name(bin) {
                return bad(format!("invalid bin '{bin}'"));
            }
        }
    }
    Ok(())
}

/// The embedded registry, parsed once. An error here is a bug in `servers.json` (a test guards it).
pub fn registry() -> Result<&'static Registry, String> {
    static REGISTRY: OnceLock<Result<Registry, String>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| Registry::parse(EMBEDDED))
        .as_ref()
        .map_err(|e| e.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(id: &str, language: &str, priority: u32) -> String {
        format!(
            r#"{{"id":"{id}","name":"{id}","languages":["{language}"],"priority":{priority},"command":"{id}","installHint":"x"}}"#
        )
    }

    fn file(servers: &[String]) -> String {
        format!(r#"{{"schemaVersion":1,"servers":[{}]}}"#, servers.join(","))
    }

    fn with_install(install: &str) -> String {
        def("a", "x", 1).replace('}', &format!(r#","install":{install}}}"#))
    }

    #[test]
    fn embedded_registry_is_valid() {
        let registry = registry().expect("servers.json must parse and validate");
        assert!(!registry.servers().is_empty());
    }

    #[test]
    fn embedded_registry_has_the_expected_install_methods() {
        let registry = registry().unwrap();
        let method = |id: &str| {
            registry
                .get(id)
                .unwrap()
                .install
                .as_ref()
                .unwrap()
                .summary()
                .map(|s| s.method)
        };
        assert_eq!(method("pylsp"), Some("uv"));
        assert_eq!(method("yaml-language-server"), Some("npm"));
        assert_eq!(
            registry
                .get("typescript-language-server")
                .unwrap()
                .install
                .as_ref()
                .unwrap()
                .dir_version(),
            "6.1.0"
        );
    }

    #[test]
    fn servers_are_ordered_by_priority_then_id() {
        let json = file(&[
            def("b", "py", 20),
            def("a", "py", 20),
            def("c", "py", 10),
            def("z", "rs", 1),
        ]);
        let registry = Registry::parse(&json).unwrap();
        let ids: Vec<&str> = registry.for_language("py").map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["c", "a", "b"]);
    }

    #[test]
    fn rejects_duplicate_ids() {
        let err = Registry::parse(&file(&[def("a", "x", 1), def("a", "y", 2)])).unwrap_err();
        assert!(err.contains("duplicate"), "{err}");
    }

    #[test]
    fn rejects_a_command_that_is_a_path() {
        let bad = def("a", "x", 1).replace(r#""command":"a""#, r#""command":"../a""#);
        assert!(Registry::parse(&file(&[bad])).is_err());
    }

    #[test]
    fn rejects_unknown_fields_and_other_schema_versions() {
        let extra = def("a", "x", 1).replace('}', r#","extra":1}"#);
        assert!(Registry::parse(&file(&[extra])).is_err());
        assert!(Registry::parse(r#"{"schemaVersion":2,"servers":[]}"#).is_err());
    }

    #[test]
    fn install_sections_are_validated() {
        let ok = with_install(r#"{"method":"uv","package":"p","version":"1.0.0","bin":"p"}"#);
        assert!(Registry::parse(&file(&[ok])).is_ok());

        let cases = [
            // an option, not a package
            r#"{"method":"uv","package":"--index-url=x","version":"1.0.0","bin":"p"}"#,
            // an extra that tries to add a second requirement
            r#"{"method":"uv","package":"p","version":"1.0.0","extras":["a,evil"],"bin":"p"}"#,
            // a version that is a path
            r#"{"method":"uv","package":"p","version":"../1","bin":"p"}"#,
            // unknown method
            r#"{"method":"curl","url":"https://x"}"#,
            // unknown field in a variant
            r#"{"method":"uv","package":"p","version":"1","bin":"p","extra":1}"#,
            // npm without packages
            r#"{"method":"npm","packages":[],"bin":"p"}"#,
            // an invalid minNode
            r#"{"method":"npm","packages":[{"name":"p","version":"1"}],"bin":"p","minNode":"new"}"#,
            // download over http, a short checksum, a bin that climbs out of the archive
            r#"{"method":"download","version":"1","platforms":{"windows-x86_64":{"url":"http://x/a.zip","sha256":"00","archive":"zip","bin":"a.exe"}}}"#,
            r#"{"method":"download","version":"1","platforms":{"windows-x86_64":{"url":"https://x/a.zip","sha256":"00","archive":"zip","bin":"a.exe"}}}"#,
        ];
        for case in cases {
            assert!(
                Registry::parse(&file(&[with_install(case)])).is_err(),
                "{case}"
            );
        }
        let sha = "a".repeat(64);
        let climbing = with_install(&format!(
            r#"{{"method":"download","version":"1","platforms":{{"windows-x86_64":{{"url":"https://x/a.zip","sha256":"{sha}","archive":"zip","bin":"../a.exe"}}}}}}"#
        ));
        assert!(Registry::parse(&file(&[climbing])).is_err());
    }

    #[test]
    fn download_summary_needs_an_asset_for_this_platform() {
        let sha = "a".repeat(64);
        let other = format!(
            r#"{{"method":"download","version":"1","platforms":{{"plan9-mips":{{"url":"https://x/a.zip","sha256":"{sha}","archive":"zip","bin":"a"}}}}}}"#
        );
        let registry = Registry::parse(&file(&[with_install(&other)])).unwrap();
        assert!(registry.servers()[0]
            .install
            .as_ref()
            .unwrap()
            .summary()
            .is_none());
    }

    #[test]
    fn versions_parse_and_compare() {
        assert_eq!(parse_version("v22.22.2\n"), Some((22, 22, 2)));
        assert_eq!(parse_version("22.13"), Some((22, 13, 0)));
        assert_eq!(parse_version("nope"), None);
        assert!(parse_version("22.22.2") > parse_version("22.13.0"));
        assert!(parse_version("18.19.1") < parse_version("22.13.0"));
    }
}
