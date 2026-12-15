//! Adapter from tree-sitter-language-pack structure results to codemap symbols.

use std::collections::HashMap;

use tree_sitter_language_pack::{
    process, ProcessConfig, StructureItem, StructureKind, SymbolKind as PackSymbolKind,
};

use crate::types::codemap::{Extracted, Symbol, SymbolKind};

pub fn extract(lang: &str, file: &str, source: &str) -> Result<Extracted, String> {
    let mut config = ProcessConfig::new(lang);
    config.structure = true;
    config.symbols = true;
    config.imports = false;
    config.exports = false;
    config.comments = false;
    config.docstrings = false;
    config.diagnostics = false;
    config.data_extraction = false;
    config.chunk_max_size = None;
    config.max_source_bytes = Some(1_000_000);
    config.parse_timeout_ms = None;
    let result = process(source, &config).map_err(|e| e.to_string())?;
    let mut out = Extracted::default();
    let mut seen = HashMap::new();
    let mut spans: Vec<(String, usize, usize)> = Vec::new();
    for item in &result.structure {
        walk(
            item,
            file,
            source,
            &mut Vec::new(),
            None,
            &mut seen,
            &mut out,
            &mut spans,
        );
    }
    for sym in result
        .symbols
        .iter()
        .filter(|s| s.kind == PackSymbolKind::Type)
    {
        let parent = spans
            .iter()
            .filter(|(_, a, b)| *a <= sym.span.start_byte && *b >= sym.span.end_byte)
            .min_by_key(|(_, a, b)| b - a)
            .map(|(n, _, _)| n.clone());
        let signature = source
            .get(sym.span.start_byte..sym.span.end_byte)
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(200)
            .collect();
        emit(
            file,
            source,
            &sym.name,
            SymbolKind::Type,
            parent,
            sym.span.start_byte,
            sym.span.end_byte,
            sym.span.start_line,
            sym.span.end_line,
            signature,
            &mut seen,
            &mut out,
        );
    }
    out.symbols.sort_by_key(|symbol| symbol.start_byte);
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk(
    item: &StructureItem,
    file: &str,
    source: &str,
    scope: &mut Vec<String>,
    owner: Option<SymbolKind>,
    seen: &mut HashMap<String, usize>,
    out: &mut Extracted,
    spans: &mut Vec<(String, usize, usize)>,
) {
    let kind = match item.kind {
        StructureKind::Class => Some(SymbolKind::Class),
        StructureKind::Struct => Some(SymbolKind::Struct),
        StructureKind::Interface => Some(SymbolKind::Interface),
        StructureKind::Enum => Some(SymbolKind::Enum),
        StructureKind::Trait => Some(SymbolKind::Trait),
        StructureKind::Function | StructureKind::Method => Some(
            if matches!(
                owner,
                Some(
                    SymbolKind::Class
                        | SymbolKind::Struct
                        | SymbolKind::Interface
                        | SymbolKind::Trait
                        | SymbolKind::Enum
                )
            ) {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            },
        ),
        StructureKind::Module | StructureKind::Namespace => None,
        StructureKind::Impl | StructureKind::Other(_) => return,
    };
    let Some(name) = item.name.as_deref() else {
        return;
    };
    let pushes_scope = matches!(
        item.kind,
        StructureKind::Class
            | StructureKind::Struct
            | StructureKind::Interface
            | StructureKind::Enum
            | StructureKind::Trait
            | StructureKind::Module
            | StructureKind::Namespace
    );
    let parent = (!scope.is_empty()).then(|| scope.join("::"));
    if let Some(kind) = kind {
        emit(
            file,
            source,
            name,
            kind,
            parent,
            item.span.start_byte,
            item.span.end_byte,
            item.span.start_line,
            item.span.end_line,
            item.signature.clone().unwrap_or_default(),
            seen,
            out,
        );
    }
    if pushes_scope {
        spans.push((
            scope
                .iter()
                .chain(std::iter::once(&name.to_string()))
                .cloned()
                .collect::<Vec<_>>()
                .join("::"),
            item.span.start_byte,
            item.span.end_byte,
        ));
    }
    if matches!(kind, Some(SymbolKind::Function | SymbolKind::Method)) {
        return;
    }
    scope.push(name.to_string());
    for child in &item.children {
        walk(child, file, source, scope, kind.or(owner), seen, out, spans);
    }
    scope.pop();
}

#[allow(clippy::too_many_arguments)]
fn emit(
    file: &str,
    source: &str,
    name: &str,
    kind: SymbolKind,
    parent: Option<String>,
    start: usize,
    end: usize,
    start_line: usize,
    end_line: usize,
    signature: String,
    seen: &mut HashMap<String, usize>,
    out: &mut Extracted,
) {
    let Some(text) = source.get(start..end) else {
        return;
    };
    let qualified_name = parent
        .as_ref()
        .map_or_else(|| name.to_string(), |p| format!("{p}::{name}"));
    let base = format!("{file}::{qualified_name}::{}", kind.as_str());
    let count = seen.entry(base.clone()).or_insert(0);
    *count += 1;
    out.symbols.push(Symbol {
        id: if *count == 1 {
            base
        } else {
            format!("{base}#{count}")
        },
        file: file.to_string(),
        kind,
        name: name.to_string(),
        qualified_name,
        signature: signature
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches(':')
            .to_string(),
        start_byte: start,
        end_byte: end,
        start_line: start_line + 1,
        end_line: end_line + 1,
        parent,
        body_hash: blake3::hash(text.as_bytes()).to_hex().to_string(),
        summary: None,
        doc: None,
        summary_hash: None,
    });
}

#[cfg(test)]
mod tests {
    use super::extract;
    use crate::services::codemap::languages;
    use crate::types::codemap::Symbol;

    const TS: &str = "class C { constructor() {} method() {} static make() {} }\ninterface I {}\nenum E { A }\nnamespace N { function g() {} }\ntype Alias = string;\nconst arrow = () => 1;";
    const PY: &str = "class C:\n    def method(self):\n        return 1\n\n    def other(self):\n        return 2\n\ndef top():\n    def nested():\n        pass\n    return nested()\n";

    fn ensure(lang: &str) {
        languages::test_support::ensure(lang);
    }

    fn pairs(symbols: &[Symbol]) -> Vec<(String, &'static str)> {
        symbols
            .iter()
            .map(|s| (s.qualified_name.clone(), s.kind.as_str()))
            .collect()
    }

    #[test]
    fn typescript_structure_and_source_order() {
        ensure("typescript");
        let out = extract("typescript", "a.ts", TS).unwrap();
        assert_eq!(
            pairs(&out.symbols),
            vec![
                ("C".into(), "class"),
                ("C::constructor".into(), "method"),
                ("C::method".into(), "method"),
                ("C::make".into(), "method"),
                ("I".into(), "interface"),
                ("E".into(), "enum"),
                ("N::g".into(), "function"),
                ("Alias".into(), "type"),
                ("arrow".into(), "function"),
            ]
        );
        assert!(!out.symbols.iter().any(|s| s.name == "N"));
        for s in &out.symbols {
            let item = &TS[s.start_byte..s.end_byte];
            if s.name != "arrow" {
                assert!(item.contains(&s.name), "{}: {item:?}", s.id);
            }
            assert_eq!(
                s.start_line,
                TS[..s.start_byte].bytes().filter(|b| *b == b'\n').count() + 1
            );
        }
        let arrow = out.symbols.iter().find(|s| s.name == "arrow").unwrap();
        assert_eq!(&TS[arrow.start_byte..arrow.end_byte], "() => 1");
    }

    #[test]
    fn python_methods_scopes_spans_and_nested_functions() {
        ensure("python");
        let out = extract("python", "a.py", PY).unwrap();
        assert_eq!(
            pairs(&out.symbols),
            vec![
                ("C".into(), "class"),
                ("C::method".into(), "method"),
                ("C::other".into(), "method"),
                ("top".into(), "function")
            ]
        );
        assert_eq!(out.symbols[1].parent.as_deref(), Some("C"));
        assert!(!out.symbols.iter().any(|s| s.name == "nested"));
        for s in &out.symbols {
            let item = &PY[s.start_byte..s.end_byte];
            assert!(item.contains(&s.name), "{}: {item:?}", s.id);
            assert_eq!(
                s.start_line,
                PY[..s.start_byte].bytes().filter(|b| *b == b'\n').count() + 1
            );
        }
        assert_eq!(out.symbols[0].start_line, 1);
    }

    #[test]
    fn hashes_are_per_item_and_duplicate_ids_are_suffixed() {
        ensure("typescript");
        let before = extract(
            "typescript",
            "a.ts",
            "function a() { return 1; }\nfunction b() { return 2; }",
        )
        .unwrap();
        let after = extract(
            "typescript",
            "a.ts",
            "function a() { return 1; }\nfunction b() { return 3; }",
        )
        .unwrap();
        for (a, b) in before.symbols.iter().zip(&after.symbols) {
            assert_eq!(a.body_hash != b.body_hash, a.name == "b");
        }
        let duplicates = extract("typescript", "a.ts", "function f() {}\nfunction f() {}").unwrap();
        assert_eq!(
            duplicates
                .symbols
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a.ts::f::function", "a.ts::f::function#2"]
        );
    }

    #[test]
    fn broken_typescript_and_python_keep_valid_items() {
        ensure("typescript");
        ensure("python");
        assert!(extract(
            "typescript",
            "a.ts",
            "function good() {}\nfunction broken( {"
        )
        .unwrap()
        .symbols
        .iter()
        .any(|s| s.name == "good"));
        assert!(
            extract("python", "a.py", "def good():\n    pass\ndef broken(:\n")
                .unwrap()
                .symbols
                .iter()
                .any(|s| s.name == "good")
        );
    }

    #[test]
    fn tsx_and_javascript_extract_without_error() {
        ensure("tsx");
        ensure("javascript");
        assert!(!extract("tsx", "a.tsx", "const App = () => <div />;")
            .unwrap()
            .symbols
            .is_empty());
        assert!(!extract("javascript", "a.js", "function run() {}")
            .unwrap()
            .symbols
            .is_empty());
    }

    #[test]
    fn namespace_type_alias_has_scope_parent_and_source_signature() {
        ensure("typescript");
        let src = "namespace N {\n  type InnerAlias = { value: string };\n}";
        let out = extract("typescript", "a.ts", src).unwrap();
        let alias = out
            .symbols
            .iter()
            .find(|s| s.name == "InnerAlias")
            .expect("the pack reports aliases nested in namespaces");
        assert_eq!(alias.parent.as_deref(), Some("N"));
        assert_eq!(alias.signature, "type InnerAlias = { value: string };");

        let local = extract(
            "typescript",
            "a.ts",
            "function outer() { type Local = string; }",
        )
        .unwrap();
        assert_eq!(
            local
                .symbols
                .iter()
                .find(|s| s.name == "Local")
                .unwrap()
                .parent,
            None
        );
    }

    #[test]
    fn large_typescript_source_is_accepted() {
        ensure("typescript");
        let src = format!("{}\nfunction afterPadding() {{}}", " ".repeat(600_000));
        assert!(extract("typescript", "generated.ts", &src).is_ok());
    }

    #[test]
    fn decorated_python_items_and_async_methods_are_found() {
        ensure("python");
        let src = "@decorate\ndef decorated():\n    pass\n\n@decorate\nclass DecoratedClass:\n    @decorate\n    async def method(self):\n        pass\n";
        let out = extract("python", "decorated.py", src).unwrap();
        let function = out.symbols.iter().find(|s| s.name == "decorated").unwrap();
        let class = out
            .symbols
            .iter()
            .find(|s| s.name == "DecoratedClass")
            .unwrap();
        let method = out.symbols.iter().find(|s| s.name == "method").unwrap();
        assert_eq!(function.kind.as_str(), "function");
        assert_eq!(class.kind.as_str(), "class");
        assert_eq!(method.kind.as_str(), "method");
        assert_eq!(
            &src[function.start_byte..function.end_byte],
            "def decorated():\n    pass"
        );
        assert_eq!(
            &src[class.start_byte..class.end_byte],
            "class DecoratedClass:\n    @decorate\n    async def method(self):\n        pass"
        );
    }

    #[test]
    fn type_alias_signature_is_collapsed_and_limited_to_200_chars() {
        ensure("typescript");
        let src = format!("type Long = {}string;", "string | ".repeat(50));
        let out = extract("typescript", "a.ts", &src).unwrap();
        let alias = out.symbols.iter().find(|s| s.name == "Long").unwrap();
        assert!(alias.signature.chars().count() <= 200);
        assert!(!alias.signature.contains("  "));
    }

    #[test]
    fn class_property_arrow_function_without_a_name_is_skipped() {
        ensure("typescript");
        let out = extract("typescript", "a.ts", "class C { run = () => 1; }").unwrap();
        assert!(!out.symbols.iter().any(|s| s.qualified_name == "C::run"));
    }
}
