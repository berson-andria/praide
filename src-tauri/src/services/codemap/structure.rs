//! Adapter from tree-sitter-language-pack structure results to codemap symbols.

use std::collections::HashMap;

use tree_sitter_language_pack::{ProcessConfig, StructureItem, StructureKind, SymbolKind as PackSymbolKind, process};

use crate::types::codemap::{Extracted, Symbol, SymbolKind};

pub fn extract(lang: &str, file: &str, source: &str) -> Result<Extracted, String> {
    let mut config = ProcessConfig::new(lang);
    config.structure = true;
    config.symbols = true;
    config.imports = false;
    config.exports = false;
    let result = process(source, &config).map_err(|e| e.to_string())?;
    let mut out = Extracted::default();
    let mut seen = HashMap::new();
    let mut spans: Vec<(String, usize, usize)> = Vec::new();
    for item in &result.structure {
        walk(item, file, source, &mut Vec::new(), None, &mut seen, &mut out, &mut spans);
    }
    for sym in result.symbols.iter().filter(|s| s.kind == PackSymbolKind::Type) {
        let parent = spans.iter().filter(|(_, a, b)| *a <= sym.span.start_byte && *b >= sym.span.end_byte)
            .max_by_key(|(_, a, b)| b - a).map(|(n, _, _)| n.clone());
        emit(file, source, &sym.name, SymbolKind::Type, parent, sym.span.start_byte,
            sym.span.end_byte, sym.span.start_line, sym.span.end_line, String::new(), &mut seen, &mut out);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk(item: &StructureItem, file: &str, source: &str, scope: &mut Vec<String>, owner: Option<SymbolKind>,
        seen: &mut HashMap<String, usize>, out: &mut Extracted, spans: &mut Vec<(String, usize, usize)>) {
    let kind = match item.kind {
        StructureKind::Class => Some(SymbolKind::Class),
        StructureKind::Struct => Some(SymbolKind::Struct),
        StructureKind::Interface => Some(SymbolKind::Interface),
        StructureKind::Enum => Some(SymbolKind::Enum),
        StructureKind::Trait => Some(SymbolKind::Trait),
        StructureKind::Function | StructureKind::Method => Some(if matches!(owner, Some(SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface | SymbolKind::Trait | SymbolKind::Enum)) { SymbolKind::Method } else { SymbolKind::Function }),
        StructureKind::Module | StructureKind::Namespace => None,
        StructureKind::Impl | StructureKind::Other(_) => return,
    };
    let Some(name) = item.name.as_deref() else { return };
    let is_scope = matches!(item.kind, StructureKind::Module | StructureKind::Namespace);
    let parent = (!scope.is_empty()).then(|| scope.join("::"));
    if let Some(kind) = kind {
        emit(file, source, name, kind, parent, item.span.start_byte, item.span.end_byte,
            item.span.start_line, item.span.end_line, item.signature.clone().unwrap_or_default(), seen, out);
        spans.push((scope.iter().chain(std::iter::once(&name.to_string())).cloned().collect::<Vec<_>>().join("::"), item.span.start_byte, item.span.end_byte));
    }
    if matches!(kind, Some(SymbolKind::Function | SymbolKind::Method)) { return; }
    scope.push(name.to_string());
    for child in &item.children { walk(child, file, source, scope, kind.or(owner), seen, out, spans); }
    scope.pop();
    let _ = is_scope;
}

#[allow(clippy::too_many_arguments)]
fn emit(file: &str, source: &str, name: &str, kind: SymbolKind, parent: Option<String>, start: usize, end: usize,
        start_line: usize, end_line: usize, signature: String, seen: &mut HashMap<String, usize>, out: &mut Extracted) {
    let Some(text) = source.get(start..end) else { return };
    let qualified_name = parent.as_ref().map_or_else(|| name.to_string(), |p| format!("{p}::{name}"));
    let base = format!("{file}::{qualified_name}::{}", kind.as_str());
    let count = seen.entry(base.clone()).or_insert(0);
    *count += 1;
    out.symbols.push(Symbol {
        id: if *count == 1 { base } else { format!("{base}#{count}") }, file: file.to_string(), kind,
        name: name.to_string(), qualified_name, signature: signature.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches(':').to_string(),
        start_byte: start, end_byte: end, start_line: start_line + 1, end_line: end_line + 1, parent,
        body_hash: blake3::hash(text.as_bytes()).to_hex().to_string(), summary: None, summary_hash: None,
    });
}
