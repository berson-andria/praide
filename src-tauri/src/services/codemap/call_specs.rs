use std::sync::OnceLock;

use serde::Deserialize;
use tree_sitter::{Node, Parser};

use crate::types::codemap::{CallKind, CallRef, Extracted, Symbol};

const EMBEDDED: &str = include_str!("call_specs.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CallSpec {
    languages: Vec<String>,
    call_node: String,
    callee_field: String,
    identifier_node: String,
    member_node: String,
    object_field: String,
    name_field: String,
    self_names: Vec<String>,
    nested_function_nodes: Vec<String>,
}

fn specs() -> Result<&'static Vec<CallSpec>, String> {
    static SPECS: OnceLock<Result<Vec<CallSpec>, String>> = OnceLock::new();
    SPECS
        .get_or_init(|| {
            let specs: Vec<CallSpec> = serde_json::from_str(EMBEDDED).map_err(|e| e.to_string())?;
            for spec in &specs {
                if spec.languages.is_empty() || spec.nested_function_nodes.is_empty() {
                    return Err("call spec must include languages and nested function nodes".into());
                }
                for lang in &spec.languages {
                    if !super::languages::can_extract(lang) {
                        return Err(format!("call spec language is not extractable: {lang}"));
                    }
                }
            }
            Ok(specs)
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn for_language(lang: &str) -> Option<&'static CallSpec> {
    specs()
        .ok()?
        .iter()
        .find(|s| s.languages.iter().any(|l| l == lang))
}

pub(super) fn extract(lang: &str, source: &str, out: &mut Extracted) {
    let Some(spec) = for_language(lang) else {
        return;
    };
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
    let symbols: Vec<Symbol> = out
        .symbols
        .iter()
        .filter(|s| s.kind.is_callable())
        .cloned()
        .collect();
    for symbol in &symbols {
        let Some(node) = find_span(root, symbol.start_byte, symbol.end_byte) else {
            continue;
        };
        collect(node, symbol, source.as_bytes(), spec, out);
    }
}

fn find_span(node: Node, start: usize, end: usize) -> Option<Node> {
    if node.start_byte() == start && node.end_byte() == end {
        return Some(node);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.start_byte() <= start && child.end_byte() >= end {
            if let Some(found) = find_span(child, start, end) {
                return Some(found);
            }
        }
    }
    None
}

fn collect(
    node: Node,
    symbol: &crate::types::codemap::Symbol,
    src: &[u8],
    spec: &CallSpec,
    out: &mut Extracted,
) {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.kind() == spec.call_node {
            if let Some(call) = call_of(n, &symbol.id, src, spec) {
                if !out.calls.contains(&call) {
                    out.calls.push(call);
                }
            }
        }
        let mut cursor = n.walk();
        let children: Vec<_> = n.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
}

fn call_of(call: Node, from: &str, src: &[u8], spec: &CallSpec) -> Option<CallRef> {
    let callee = call.child_by_field_name(&spec.callee_field)?;
    let text = |n: Node| String::from_utf8_lossy(&src[n.byte_range()]).into_owned();
    let (name, qualifier, kind) = if callee.kind() == spec.identifier_node {
        (text(callee), None, CallKind::Bare)
    } else if callee.kind() == spec.member_node {
        let object = callee.child_by_field_name(&spec.object_field)?;
        let name = text(callee.child_by_field_name(&spec.name_field)?);
        if spec.self_names.iter().any(|s| s == &text(object)) {
            (name, None, CallKind::SelfMethod)
        } else if object.kind() == spec.identifier_node
            && text(object).chars().next().is_some_and(char::is_uppercase)
        {
            (name, Some(text(object)), CallKind::Path)
        } else {
            (name, None, CallKind::Method)
        }
    } else {
        return None;
    };
    Some(CallRef {
        from: from.into(),
        name,
        qualifier,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_specs_are_valid_and_cover_requested_languages() {
        let specs = specs().expect("call_specs.json must validate");
        for lang in ["typescript", "tsx", "javascript", "python"] {
            assert!(super::super::languages::can_extract(lang));
            assert!(for_language(lang).is_some(), "missing {lang}");
        }
        assert_eq!(specs.len(), 2);
    }

    #[test]
    fn grammars_confirm_call_and_callee_node_fields() {
        for (lang, src, call, member, obj, name) in [
            ("typescript", "class C { method(){ step(); this.step(); obj.run(); Foo.make(); function nested(){} const arrow = () => {}; const expr = function() {}; } }", "call_expression", "member_expression", "object", "property"),
            ("tsx", "class C { method(){ step(); this.step(); obj.run(); Foo.make(); function nested(){} const arrow = () => {}; const expr = function() {}; } }", "call_expression", "member_expression", "object", "property"),
            ("javascript", "class C { method(){ step(); this.step(); obj.run(); Foo.make(); function nested(){} const arrow = () => {}; const expr = function() {}; } }", "call_expression", "member_expression", "object", "property"),
            ("python", "def f():\n step()\n self.step()\n obj.run()\n Foo.make()\n def nested(): pass\n f = lambda: 1\n", "call", "attribute", "object", "attribute"),
        ] {
            super::super::languages::test_support::ensure(lang);
            let language = super::super::languages::load(lang).unwrap();
            let mut parser = Parser::new();
            parser.set_language(&language).unwrap();
            let tree = parser.parse(src, None).unwrap();
            let spec = for_language(lang).unwrap();
            assert!(tree.root_node().to_sexp().contains(call));
            assert!(tree.root_node().to_sexp().contains(member));
            let mut stack = vec![tree.root_node()];
            let mut found = false;
            while let Some(node) = stack.pop() {
                if node.kind() == call {
                    found = true;
                    let callee = node.child_by_field_name(&spec.callee_field).unwrap();
                    if callee.kind() == member {
                        assert!(callee.child_by_field_name(obj).is_some());
                        assert!(callee.child_by_field_name(name).is_some());
                    }
                }
                let mut cursor = node.walk();
                stack.extend(node.children(&mut cursor));
            }
            assert!(found, "{lang}");
            let mut kinds = Vec::new();
            let mut nodes = vec![tree.root_node()];
            while let Some(node) = nodes.pop() {
                kinds.push(node.kind());
                let mut cursor = node.walk();
                nodes.extend(node.children(&mut cursor));
            }
            for nested in &spec.nested_function_nodes {
                assert!(kinds.contains(&nested.as_str()), "{lang} missing grammar node {nested}");
            }
        }
    }

    #[test]
    fn collects_expected_calls_for_typescript_and_python() {
        use CallKind::*;
        let ts = "class C { method() { step(); this.step(); obj.run(); Foo.make(); function nested(){ inner(); } const cb = () => arrow(); } } const arrowOwner = () => arrowSymbolCall();";
        super::super::languages::test_support::ensure("typescript");
        let mut ts_out = super::super::structure::extract("typescript", "a.ts", ts).unwrap();
        extract("typescript", ts, &mut ts_out);
        let method = ts_out.symbols.iter().find(|s| s.name == "method").unwrap();
        let got: Vec<_> = ts_out
            .calls
            .iter()
            .map(|c| {
                (
                    c.from.as_str(),
                    c.name.as_str(),
                    c.qualifier.as_deref(),
                    c.kind,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (method.id.as_str(), "step", None, Bare),
                (method.id.as_str(), "step", None, SelfMethod),
                (method.id.as_str(), "run", None, Method),
                (method.id.as_str(), "make", Some("Foo"), Path),
                (method.id.as_str(), "inner", None, Bare),
                (method.id.as_str(), "arrow", None, Bare),
                ("a.ts::arrowOwner::function", "arrowSymbolCall", None, Bare),
            ]
        );
        let py = "class C:\n    def method(self):\n        step()\n        self.step()\n        cls.make()\n        obj.run()\n        Foo.make()\n        def nested():\n            inner()\n";
        super::super::languages::test_support::ensure("python");
        let mut py_out = super::super::structure::extract("python", "a.py", py).unwrap();
        extract("python", py, &mut py_out);
        let method = py_out.symbols.iter().find(|s| s.name == "method").unwrap();
        let got: Vec<_> = py_out
            .calls
            .iter()
            .map(|c| {
                (
                    c.from.as_str(),
                    c.name.as_str(),
                    c.qualifier.as_deref(),
                    c.kind,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (method.id.as_str(), "step", None, Bare),
                (method.id.as_str(), "step", None, SelfMethod),
                (method.id.as_str(), "make", None, SelfMethod),
                (method.id.as_str(), "run", None, Method),
                (method.id.as_str(), "make", Some("Foo"), Path),
                (method.id.as_str(), "inner", None, Bare),
            ]
        );
    }
}
