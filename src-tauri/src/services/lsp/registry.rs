//! The registry of language servers Praide knows about (`servers.json`, embedded in the binary).
//! Adding a server is one JSON entry; several servers may serve the same language.

use std::collections::HashSet;
use std::sync::OnceLock;

use serde::Deserialize;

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
    if s.command.is_empty()
        || s.command
            .contains(|c: char| c == '/' || c == '\\' || c.is_whitespace())
    {
        return Err(format!(
            "lsp registry: '{}' command must be a bare program name",
            s.id
        ));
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

    #[test]
    fn embedded_registry_is_valid() {
        let registry = registry().expect("servers.json must parse and validate");
        assert!(!registry.servers().is_empty());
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
}
