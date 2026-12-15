//! Extract intent tags and source documentation comments and docstrings.

use tree_sitter::{Node, Parser};

use crate::types::codemap::Symbol;

/// Annotates symbols from their source documentation. Missing grammars and parse errors are ignored.
pub fn annotate(lang: &str, source: &str, symbols: &mut [Symbol]) {
    let Ok(language) = super::languages::load(lang) else {
        return;
    };
    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return;
    }
    let Some(tree) = parser.parse(source, None) else {
        return;
    };
    let root = tree.root_node();
    for symbol in symbols {
        let Some(node) = smallest_covering(root, symbol.start_byte, symbol.end_byte) else {
            continue;
        };
        let node = identical_parent_chain(node, symbol.start_byte, symbol.end_byte);
        let doc = match lang {
            "rust" => rust_doc(node, source),
            "typescript" | "tsx" | "javascript" => js_doc(node, source),
            "python" => python_doc(node, source),
            _ => None,
        };
        let doc = doc.map(|text| {
            let lines = if lang == "python" {
                text.lines().map(str::trim).collect::<Vec<_>>().join("\n")
            } else {
                text.lines()
                    .map(str::trim_end)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            trim_blank_lines(&lines)
                .chars()
                .take(1500)
                .collect::<String>()
        });
        let doc = doc.filter(|text| !text.is_empty());
        symbol.summary = doc.as_deref().and_then(extract_intent);
        symbol.doc = doc;
    }
}

fn smallest_covering(node: Node<'_>, start: usize, end: usize) -> Option<Node<'_>> {
    if node.start_byte() > start || node.end_byte() < end {
        return None;
    }
    for child in node.children(&mut node.walk()) {
        if let Some(found) = smallest_covering(child, start, end) {
            return Some(found);
        }
    }
    Some(node)
}

fn identical_parent_chain(mut node: Node<'_>, start: usize, end: usize) -> Node<'_> {
    while let Some(parent) = node.parent() {
        if parent.start_byte() != start || parent.end_byte() != end {
            break;
        }
        node = parent;
    }
    node
}

fn rust_doc(node: Node<'_>, source: &str) -> Option<String> {
    let mut cursor = node;
    let mut comments = Vec::new();
    while let Some(prev) = cursor.prev_sibling() {
        match prev.kind() {
            "attribute_item" => cursor = prev,
            "line_comment" | "block_comment" if rust_outer_doc(prev) => {
                comments.push(clean_rust_comment(text(prev, source)));
                cursor = prev;
            }
            _ => break,
        }
    }
    if comments.is_empty() {
        return None;
    }
    comments.reverse();
    Some(comments.join("\n"))
}

fn rust_outer_doc(node: Node<'_>) -> bool {
    node.child_by_field_name("outer").is_some()
}

fn clean_rust_comment(comment: &str) -> String {
    let t = comment.trim();
    if t.starts_with("///") {
        return t
            .lines()
            .map(|line| {
                let content = line
                    .trim_start()
                    .strip_prefix("///")
                    .unwrap_or(line.trim_start());
                content.strip_prefix(' ').unwrap_or(content)
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    clean_block(t, "/**", "*/")
}

fn js_doc(node: Node<'_>, source: &str) -> Option<String> {
    let mut wrapper = node;
    loop {
        let Some(parent) = wrapper.parent() else {
            break;
        };
        if matches!(
            parent.kind(),
            "export_statement" | "lexical_declaration" | "variable_declarator"
        ) {
            wrapper = parent;
        } else {
            break;
        }
    }
    let mut line_anchor = wrapper;
    if wrapper.kind() == "method_definition" {
        while let Some(prev) = line_anchor.prev_sibling() {
            if prev.kind() == "decorator" {
                line_anchor = prev;
            } else {
                break;
            }
        }
    }
    let comment = line_anchor.prev_sibling()?;
    if comment.kind() != "comment" || !text(comment, source).trim_start().starts_with("/**") {
        return None;
    }
    let source_bytes = source.as_bytes();
    let after = &source_bytes[comment.end_byte()..line_anchor.start_byte()];
    if after.iter().filter(|&&b| b == b'\n').count() != 1
        || after[after.iter().rposition(|&b| b == b'\n').unwrap() + 1..]
            .iter()
            .any(|b| !matches!(b, b' ' | b'\t' | b'\r'))
    {
        return None;
    }
    Some(clean_block(text(comment, source), "/**", "*/"))
}

fn python_doc(node: Node<'_>, source: &str) -> Option<String> {
    if !matches!(node.kind(), "function_definition" | "class_definition") {
        return None;
    }
    let body = node
        .child_by_field_name("body")
        .or_else(|| node.named_child(node.named_child_count().saturating_sub(1) as u32))?;
    if body.start_position().row <= node.start_position().row {
        return None;
    }
    let first = body.named_child(0)?;
    let string = if first.kind() == "expression_statement" {
        first.named_child(0)?
    } else {
        first
    };
    if string.kind() != "string" {
        return None;
    }
    let start = string.named_child(0)?;
    let prefix = text(start, source);
    if prefix.chars().any(|c| matches!(c, 'f' | 'F' | 'b' | 'B')) {
        return None;
    }
    let raw = text(string, source);
    let quote_at = raw.find(['\'', '"'])?;
    let q = raw.as_bytes()[quote_at] as char;
    let triple = raw.get(quote_at..quote_at + 3)? == q.to_string().repeat(3);
    let width = if triple { 3 } else { 1 };
    if raw.len() < quote_at + width * 2 {
        return None;
    }
    Some(raw[quote_at + width..raw.len() - width].to_string())
}

fn clean_block(comment: &str, open: &str, close: &str) -> String {
    let mut s = comment.trim();
    s = s.strip_prefix(open).unwrap_or(s);
    s = s.strip_suffix(close).unwrap_or(s);
    s.lines()
        .map(|line| {
            line.trim_start()
                .strip_prefix('*')
                .map(|v| v.strip_prefix(' ').unwrap_or(v))
                .unwrap_or(line.trim_start())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn trim_blank_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(start, |i| i + 1);
    lines[start..end].join("\n")
}

fn extract_intent(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|line| {
        let line = line.trim_start();
        line.strip_prefix("@intent")
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
    })?;
    let mut parts = Vec::new();
    let first = lines[start].trim_start().strip_prefix("@intent")?.trim();
    if !first.is_empty() {
        parts.push(first);
    }
    for line in &lines[start + 1..] {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('@') {
            break;
        }
        parts.push(trimmed);
    }
    let collapsed = parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed.chars().take(300).collect())
    }
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::annotate;
    use crate::services::codemap::{extract::Extractor, languages, structure};

    fn run(lang: &str, source: &str, expected: &[(&str, Option<&str>)]) {
        languages::test_support::ensure(lang);
        let extracted = if lang == "rust" {
            Extractor::new().extract(lang, "a.rs", source).unwrap()
        } else {
            structure::extract(lang, "a", source).unwrap()
        };
        let mut annotated = extracted.symbols.clone();
        annotate(lang, source, &mut annotated);
        for (name, summary) in expected {
            let symbol = annotated
                .iter()
                .find(|s| s.name == *name)
                .unwrap_or_else(|| panic!("missing {name}"));
            if source.contains("@intent") {
                assert_eq!(
                    symbol.summary.as_deref(),
                    *summary,
                    "{lang} {name} in {source:?}"
                );
                assert!(
                    symbol
                        .doc
                        .as_deref()
                        .is_some_and(|doc| doc.contains("@intent")),
                    "{lang} {name} retained doc: {:?}",
                    symbol.doc
                );
            } else {
                assert_eq!(
                    symbol.summary, None,
                    "legacy docs are not intent: {lang} {name}"
                );
                if let Some(legacy_start) = summary {
                    assert!(
                        symbol
                            .doc
                            .as_deref()
                            .is_some_and(|doc| doc.starts_with(legacy_start)),
                        "{lang} {name} doc: {:?}",
                        symbol.doc
                    );
                } else if source.contains("@tag only") {
                    assert_eq!(symbol.doc.as_deref(), Some("@tag only"));
                } else {
                    assert_eq!(symbol.doc, None, "{lang} {name} in {source:?}");
                }
            }
        }
        for before in &extracted.symbols {
            let after = annotated.iter().find(|s| s.id == before.id).unwrap();
            assert_eq!(
                (
                    before.id.as_str(),
                    before.start_byte,
                    before.end_byte,
                    before.body_hash.as_str()
                ),
                (
                    after.id.as_str(),
                    after.start_byte,
                    after.end_byte,
                    after.body_hash.as_str()
                )
            );
        }
    }

    #[test]
    fn typescript_comments_and_wrappers() {
        run(
            "typescript",
            "/** exported function */\nexport function f() {}",
            &[("f", Some("exported function"))],
        );
        run(
            "typescript",
            "/** arrow docs */\nexport const f = () => 1;",
            &[("f", Some("arrow docs"))],
        );
        run(
            "typescript",
            "class C { /** method docs */\n @dec\n f() {} }",
            &[("f", Some("method docs"))],
        );
        run(
            "typescript",
            "/** blank */\n\nfunction f() {}",
            &[("f", None)],
        );
        run("typescript", "// line\nfunction f() {}", &[("f", None)]);
        run(
            "typescript",
            "/* ordinary */\nfunction f() {}",
            &[("f", None)],
        );
        run(
            "typescript",
            "/**\n * @tag only\n */\nfunction f() {}",
            &[("f", None)],
        );
        run(
            "typescript",
            "/** CRLF docs */\r\nfunction f() {}",
            &[("f", Some("CRLF docs"))],
        );
    }

    #[test]
    fn rust_outer_docs_and_attribute_orders() {
        run(
            "rust",
            "/// first\n/// second\n/// third\n#[derive(Clone)]\nfn f() {}",
            &[("f", Some("first"))],
        );
        run(
            "rust",
            "#[derive(Clone)]\n/// after attr\nfn f() {}",
            &[("f", Some("after attr"))],
        );
        run(
            "rust",
            "/** block docs\n * next line\n */\nfn f() {}",
            &[("f", Some("block docs"))],
        );
        run("rust", "//! inner\nfn f() {}", &[("f", None)]);
        run(
            "rust",
            "//! inner\n/// outer\nfn f() {}",
            &[("f", Some("outer"))],
        );
        run("rust", "/// doc\n// plain\nfn f() {}", &[("f", None)]);
        run(
            "rust",
            "/// CRLF docs\r\nfn f() {}",
            &[("f", Some("CRLF docs"))],
        );
    }

    #[test]
    fn python_docstrings() {
        run(
            "python",
            "def f():\n    'single docs'\n",
            &[("f", Some("single docs"))],
        );
        run(
            "python",
            "def f():\n    \"\"\"triple docs\"\"\"\n",
            &[("f", Some("triple docs"))],
        );
        run(
            "python",
            "def f():\n    r\"raw docs\"\n",
            &[("f", Some("raw docs"))],
        );
        run(
            "python",
            "class C:\n    \"class docs\"\n    def f(self):\n        \"method docs\"\n",
            &[("C", Some("class docs")), ("f", Some("method docs"))],
        );
        run(
            "python",
            "async def f():\n    \"async docs\"\n",
            &[("f", Some("async docs"))],
        );
        run(
            "python",
            "def f():\n    # comment first\n    \"doc after comment\"\n",
            &[("f", Some("doc after comment"))],
        );
        run(
            "python",
            "def f():\n    pass\n    \"not doc\"\n",
            &[("f", None)],
        );
        run("python", "def f():\n    f\"not doc\"\n", &[("f", None)]);
        run("python", "def f():\n    \"a\" \"b\"\n", &[("f", None)]);
        run("python", "def f(): \"one line\"", &[("f", None)]);
        run(
            "python",
            "def f():\r\n    \"CRLF docs\"\r\n",
            &[("f", Some("CRLF docs"))],
        );
        languages::test_support::ensure("rust");
        let long = "x".repeat(600);
        let source = format!("/// {long}\nfn f() {{}}");
        let out = Extractor::new().extract("rust", "a.rs", &source).unwrap();
        assert_eq!(out.symbols[0].summary, None);
        assert_eq!(
            out.symbols[0].doc.as_deref(),
            Some(long.chars().take(1500).collect::<String>().as_str())
        );
    }

    #[test]
    fn intent_tags_and_limits() {
        run(
            "typescript",
            "/** @intent Find users */\nfunction f() {}",
            &[("f", Some("Find users"))],
        );
        run(
            "typescript",
            "/**\n * @intent Find\n * matching users\n */\nfunction f() {}",
            &[("f", Some("Find matching users"))],
        );
        run(
            "typescript",
            "/** @intent Find users\n * @returns data\n */\nfunction f() {}",
            &[("f", Some("Find users"))],
        );
        run(
            "typescript",
            "/** @intent Find users\n *\n * extra docs\n */\nfunction f() {}",
            &[("f", Some("Find users"))],
        );
        run(
            "typescript",
            "/** @intents not a tag */\nfunction f() {}",
            &[("f", None)],
        );
        run(
            "typescript",
            "/** @intent\n */\nfunction f() {}",
            &[("f", None)],
        );
        run(
            "rust",
            "/// @intent Parse requests\nfn f() {}",
            &[("f", Some("Parse requests"))],
        );
        run(
            "typescript",
            "/**\n * @intent Use JSDoc\n */\nfunction f() {}",
            &[("f", Some("Use JSDoc"))],
        );
        run(
            "typescript",
            "/** @intent CRLF works */\r\nfunction f() {}",
            &[("f", Some("CRLF works"))],
        );
        run(
            "python",
            "def f():\n    \"\"\"@intent\n    Parse input\n    \"\"\"\n",
            &[("f", Some("Parse input"))],
        );

        languages::test_support::ensure("rust");
        let intent = "x".repeat(350);
        let source = format!("/// @intent {intent}\nfn f() {{}} ");
        let out = Extractor::new().extract("rust", "a.rs", &source).unwrap();
        let mut symbols = out.symbols.clone();
        annotate("rust", &source, &mut symbols);
        assert_eq!(
            symbols[0].summary.as_deref(),
            Some("x".repeat(300).as_str())
        );

        let doc = "x".repeat(1600);
        let source = format!("/// {doc}\nfn f() {{}} ");
        let out = Extractor::new().extract("rust", "a.rs", &source).unwrap();
        let mut symbols = out.symbols.clone();
        annotate("rust", &source, &mut symbols);
        assert_eq!(symbols[0].doc.as_deref(), Some("x".repeat(1500).as_str()));
        assert_eq!(symbols[0].summary, None);
    }
}
