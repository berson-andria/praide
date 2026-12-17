use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SymbolKind {
    Function,
    Method,
    Struct,
    Enum,
    Trait,
    Class,
    Interface,
    Type,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolKind::Function => "function",
            SymbolKind::Method => "method",
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Trait => "trait",
            SymbolKind::Class => "class",
            SymbolKind::Interface => "interface",
            SymbolKind::Type => "type",
        }
    }

    /// Kinds that take part in the call graph.
    pub fn is_callable(self) -> bool {
        matches!(self, SymbolKind::Function | SymbolKind::Method)
    }
}

#[cfg(test)]
impl SymbolKind {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "function" => SymbolKind::Function,
            "method" => SymbolKind::Method,
            "struct" => SymbolKind::Struct,
            "enum" => SymbolKind::Enum,
            "trait" => SymbolKind::Trait,
            "class" => SymbolKind::Class,
            "interface" => SymbolKind::Interface,
            "type" => SymbolKind::Type,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod symbol_kind_tests {
    use super::SymbolKind;

    #[test]
    fn new_kinds_have_wire_strings_and_are_not_callable() {
        for (kind, wire) in [
            (SymbolKind::Class, "class"),
            (SymbolKind::Interface, "interface"),
            (SymbolKind::Type, "type"),
        ] {
            assert_eq!(kind.as_str(), wire);
            assert_eq!(SymbolKind::parse(wire), Some(kind));
            assert!(!kind.is_callable());
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<SymbolKind>(&format!("\"{wire}\"")).unwrap(),
                kind
            );
        }
    }
}

/// One named item of the code map (function, method, type...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Symbol {
    /// `<file>::<qualified_name>::<kind>`, with `#2`, `#3`... when that repeats in a file.
    pub id: String,
    /// Path relative to the workspace root, always with `/`.
    pub file: String,
    pub kind: SymbolKind,
    pub name: String,
    /// `Type::method`, `module::function`...
    pub qualified_name: String,
    /// Declaration up to (not including) the body, whitespace collapsed.
    pub signature: String,
    pub start_byte: usize,
    pub end_byte: usize,
    /// 1-based, inclusive.
    pub start_line: usize,
    pub end_line: usize,
    /// Qualified name of the enclosing impl / trait / module.
    pub parent: Option<String>,
    /// blake3 of the full item text.
    pub body_hash: String,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexProgress {
    pub done: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStats {
    pub scanned: usize,
    pub parsed: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub removed: usize,
    pub symbols: usize,
}

/// How a call was written, which decides how it can be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallKind {
    /// `foo()`
    Bare,
    /// `Type::foo()` / `module::foo()` / `Self::foo()`
    Path,
    /// `self.foo()`
    SelfMethod,
    /// `value.foo()`
    Method,
}

/// One call found inside a function body. Only names: resolving them to symbols happens at query time,
/// so a callee that is added or edited later in another file is still found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallRef {
    /// Id of the calling symbol.
    pub from: String,
    pub name: String,
    /// `Type` in `Type::foo()`, `module` in `module::foo()`.
    pub qualifier: Option<String>,
    pub kind: CallKind,
}

/// What parsing one file produces.
#[derive(Debug, Clone, Default)]
pub struct Extracted {
    pub symbols: Vec<Symbol>,
    pub calls: Vec<CallRef>,
}

/// A caller or callee. `exact` is false when the name matched several candidates and the map cannot tell which.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub symbol: Symbol,
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolBrief {
    pub id: String,
    pub kind: SymbolKind,
    pub name: String,
    pub qualified_name: String,
    pub signature: String,
    pub start_line: usize,
    pub end_line: usize,
    pub parent: Option<String>,
}

impl From<&Symbol> for SymbolBrief {
    fn from(s: &Symbol) -> Self {
        Self {
            id: s.id.clone(),
            kind: s.kind,
            name: s.name.clone(),
            qualified_name: s.qualified_name.clone(),
            signature: s.signature.clone(),
            start_line: s.start_line,
            end_line: s.end_line,
            parent: s.parent.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkBrief {
    pub symbol: SymbolBrief,
    pub exact: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalCall {
    pub name: String,
    pub qualifier: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolView {
    pub symbol: SymbolBrief,
    pub source: String,
    pub leading: Vec<String>,
    pub fresh: bool,
    pub truncated: bool,
    pub callers: Vec<LinkBrief>,
    pub callees: Vec<LinkBrief>,
    pub callers_total: usize,
    pub callees_total: usize,
    pub external_calls: Vec<ExternalCall>,
    pub links_truncated: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outline {
    pub file: String,
    pub symbols: Vec<SymbolBrief>,
    pub fresh: bool,
    pub truncated: bool,
}

/// The workspace as folders -> files -> symbols.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TreeNode {
    Folder {
        name: String,
        path: String,
        children: Vec<TreeNode>,
    },
    File {
        name: String,
        path: String,
        lang: String,
        symbols: Vec<Symbol>,
    },
}

/// A language found in the workspace whose parser is not installed yet.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingLanguage {
    pub name: String,
    /// How many files are waiting for it.
    pub files: usize,
}
