//! Trust-aware, in-memory search over extracted symbol metadata.

use std::collections::HashSet;

use crate::types::codemap::{IntentCoverage, IntentHit, IntentSearch, IntentTrust, Symbol};

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "of", "for", "to", "in", "on", "and", "or", "is", "are", "it", "this",
    "that", "with", "by", "as", "at", "be",
];
const FILLER: &[&str] = &[
    "component",
    "function",
    "method",
    "class",
    "interface",
    "struct",
    "enum",
    "trait",
    "type",
    "helper",
    "utility",
    "handler",
    "wrapper",
    "implementation",
];
const LABELED_INTENT_WEIGHT: f32 = 3.0;
const NAME_WEIGHT: f32 = 2.0;
const DOC_WEIGHT: f32 = 1.5;
const PARENT_WEIGHT: f32 = 1.0;
const SIGNATURE_WEIGHT: f32 = 0.75;
const ALL_TOKENS_BONUS: f32 = 1.25;

pub fn search(symbols: &[Symbol], query: &str, limit: usize) -> IntentSearch {
    let mut query_tokens: Vec<String> = tokens(query).into_iter().collect();
    query_tokens.sort();
    let mut coverage = IntentCoverage::default();
    let trusts: Vec<_> = symbols.iter().map(|symbol| trust(symbol)).collect();
    for (symbol, trust) in symbols.iter().zip(&trusts) {
        if symbol.kind.is_callable() {
            coverage.callables += 1;
            match trust {
                IntentTrust::Labeled => coverage.labeled += 1,
                IntentTrust::Legacy => coverage.legacy += 1,
                IntentTrust::None => coverage.none += 1,
            }
        }
    }
    if query_tokens.is_empty() {
        return IntentSearch {
            hits: Vec::new(),
            coverage,
        };
    }
    let mut hits = Vec::new();
    for (symbol, trust) in symbols.iter().zip(trusts) {
        let name = tokens(&symbol.name);
        let parent_names = tokens(symbol.parent.as_deref().unwrap_or(""));
        let qualified = tokens(&symbol.qualified_name);
        let intent = if trust == IntentTrust::Labeled {
            tokens(symbol.summary.as_deref().unwrap_or(""))
        } else {
            HashSet::new()
        };
        let mut docs = tokens(symbol.doc.as_deref().unwrap_or(""));
        if trust == IntentTrust::Legacy {
            docs.extend(tokens(symbol.summary.as_deref().unwrap_or("")));
        }
        let mut parent = qualified;
        parent.extend(parent_names);
        let signature = tokens(&symbol.signature);
        let mut score = 0.0;
        let mut matched = 0;
        for query_token in &query_tokens {
            let mut token_score = 0.0;
            for (field, weight) in [
                (&intent, LABELED_INTENT_WEIGHT),
                (&name, NAME_WEIGHT),
                (&docs, DOC_WEIGHT),
                (&parent, PARENT_WEIGHT),
                (&signature, SIGNATURE_WEIGHT),
            ] {
                if let Some(match_weight) = field
                    .iter()
                    .filter_map(|candidate| match_token(query_token, candidate))
                    .max_by(f32::total_cmp)
                {
                    token_score += match_weight * weight;
                }
            }
            if token_score > 0.0 {
                matched += 1;
                score += token_score;
            }
        }
        if matched == 0 {
            continue;
        }
        if matched == query_tokens.len() {
            score *= ALL_TOKENS_BONUS;
        }
        hits.push(IntentHit {
            symbol: symbol.clone(),
            trust,
            score,
        });
    }
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| trust_rank(b.trust).cmp(&trust_rank(a.trust)))
            .then_with(|| a.symbol.qualified_name.cmp(&b.symbol.qualified_name))
            .then_with(|| a.symbol.id.cmp(&b.symbol.id))
    });
    hits.truncate(limit.clamp(1, 50));
    IntentSearch { hits, coverage }
}

fn trust(symbol: &Symbol) -> IntentTrust {
    match symbol.summary.as_deref() {
        Some(summary) if !low_information(summary, symbol) => IntentTrust::Labeled,
        Some(_) => IntentTrust::Legacy,
        None if symbol.doc.is_some() => IntentTrust::Legacy,
        None => IntentTrust::None,
    }
}

fn low_information(summary: &str, symbol: &Symbol) -> bool {
    let upper = summary.trim_start().to_ascii_uppercase();
    if ["TODO", "FIXME", "XXX", "HACK"]
        .iter()
        .any(|tag| upper.starts_with(tag))
    {
        return true;
    }
    let name = tokens(&symbol.name);
    let mut allowed = name;
    allowed.extend(tokens(symbol.parent.as_deref().unwrap_or("")));
    allowed.extend(FILLER.iter().map(|s| (*s).to_string()));
    let words = tokens(summary);
    !words.is_empty() && words.iter().all(|word| allowed.contains(word))
}

fn match_token(query: &str, candidate: &str) -> Option<f32> {
    if query == candidate {
        Some(1.0)
    } else if query.chars().count() >= 4 && candidate.starts_with(query) {
        Some(0.5)
    } else {
        None
    }
}

fn tokens(text: &str) -> HashSet<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = HashSet::new();
    let mut current = String::new();
    for (i, ch) in chars.iter().copied().enumerate() {
        if !ch.is_alphanumeric() {
            push_token(&mut out, &mut current);
            continue;
        }
        let boundary = ch.is_uppercase()
            && !current.is_empty()
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_numeric()
                || (chars.get(i + 1).is_some_and(|next| next.is_lowercase())
                    && chars[i - 1].is_uppercase()));
        if boundary {
            push_token(&mut out, &mut current);
        }
        current.extend(ch.to_lowercase());
    }
    push_token(&mut out, &mut current);
    out
}

fn push_token(out: &mut HashSet<String>, current: &mut String) {
    if current.chars().count() >= 2 && !STOPWORDS.contains(&current.as_str()) {
        out.insert(std::mem::take(current));
    } else {
        current.clear();
    }
}

fn trust_rank(trust: IntentTrust) -> u8 {
    match trust {
        IntentTrust::Labeled => 2,
        IntentTrust::Legacy => 1,
        IntentTrust::None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::codemap::SymbolKind;

    fn sym(
        id: &str,
        name: &str,
        summary: Option<&str>,
        doc: Option<&str>,
        signature: &str,
    ) -> Symbol {
        Symbol {
            id: id.into(),
            file: "a.rs".into(),
            kind: SymbolKind::Function,
            name: name.into(),
            qualified_name: name.into(),
            signature: signature.into(),
            start_byte: 0,
            end_byte: 1,
            start_line: 1,
            end_line: 1,
            parent: None,
            body_hash: "h".into(),
            summary: summary.map(str::to_owned),
            doc: doc.map(str::to_owned),
            summary_hash: None,
        }
    }

    #[test]
    fn ranks_fields_prefixes_bonus_and_ties_deterministically() {
        let symbols = vec![
            sym("sig", "a", None, None, "find user"),
            sym("doc", "a", None, Some("find user"), ""),
            sym("name", "findUser", None, None, ""),
            sym("intent", "a", Some("find user"), None, ""),
        ];
        let result = search(&symbols, "find user", 50);
        assert_eq!(result.hits[0].symbol.id, "intent");
        assert_eq!(result.hits[1].symbol.id, "name");
        assert_eq!(
            search(
                &[
                    sym("prefix", "a", None, None, "authentication"),
                    sym("exact", "a", None, None, "auth")
                ],
                "auth",
                50
            )
            .hits[0]
                .symbol
                .id,
            "exact"
        );
        assert_eq!(
            search(
                &[
                    sym("b", "same", None, None, ""),
                    sym("a", "same", None, None, "")
                ],
                "same",
                50
            )
            .hits
            .iter()
            .map(|h| h.symbol.id.as_str())
            .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(
            search(
                &[sym("bonus", "alpha", None, None, "beta")],
                "alpha beta",
                50
            )
            .hits[0]
                .score
                > search(&[sym("plain", "alpha", None, None, "")], "alpha beta", 50).hits[0].score
        );
    }

    #[test]
    fn trust_coverage_low_information_name_fallback_and_limits() {
        let mut a = sym("restated", "loadUser", Some("load user"), None, "");
        let b = sym("component", "thing", Some("component"), None, "");
        let c = sym("todo", "task", Some("TODO: later"), None, "");
        let d = sym("none", "loadAccount", None, None, "");
        let mut ty = sym("type", "loadType", None, Some("legacy docs"), "");
        ty.kind = SymbolKind::Struct;
        a.parent = Some("Loader".into());
        let set = vec![a, b, c, d, ty];
        let result = search(&set, "load", 50);
        assert!(result.hits.iter().any(|hit| hit.symbol.id == "none"));
        assert!(result.hits.len() >= 1);
        assert_eq!(
            result.coverage,
            IntentCoverage {
                callables: 4,
                labeled: 0,
                legacy: 3,
                none: 1
            }
        );
        assert!(search(&set, "the and", 10).hits.is_empty());
        assert!(search(&set, "", 10).hits.is_empty());
        assert!(search(&set, "load", 1000).hits.len() <= 50);
        assert_eq!(search(&set, "load", 1).hits.len(), 1);
        assert_eq!(search(&set, "load", 0).hits.len(), 1);
        assert_eq!(search(&set, "load", 50).coverage.callables, 4);
        assert!(search(&set, "thing", 50)
            .hits
            .iter()
            .any(|h| h.symbol.id == "component"));
    }
}
