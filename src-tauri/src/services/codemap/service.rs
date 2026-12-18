//! The code map's public API: open a workspace, keep it indexed, query it.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::extract::Extractor;
use super::graph;
use super::languages;
use super::store::{FileRecord, Store};
use super::tree;
use crate::types::codemap::{
    ExternalCall, Extracted, IndexProgress, IndexStats, Link, LinkBrief, MissingLanguage, Outline,
    Symbol, SymbolBrief, SymbolView, TreeNode,
};
use tauri_plugin_log::log::info;

/// Source files bigger than this are generated or minified: listed, but not parsed.
const MAX_PARSE_BYTES: u64 = 1_000_000;
/// `lang` of a file the map can list but has no way to read.
const OTHER: &str = "other";

pub struct CodeMapService {
    root: PathBuf,
    store: Store,
}

pub enum SymbolTarget<'a> {
    Id(&'a str),
    Qualified {
        file: &'a str,
        qualified_name: &'a str,
    },
}
pub enum OutlineTarget<'a> {
    File(&'a str),
    Symbol(&'a str),
}

fn link_brief(link: Link) -> LinkBrief {
    LinkBrief {
        symbol: SymbolBrief::from(&link.symbol),
        exact: link.exact,
    }
}

fn resolve_callees(
    caller: &Symbol,
    calls: &[crate::types::codemap::CallRef],
    mut named: impl FnMut(&str) -> Vec<Symbol>,
) -> Vec<Link> {
    let family = languages::family(&caller.file);
    let mut links = Vec::new();
    for call in calls {
        let candidates: Vec<Symbol> = named(&call.name)
            .into_iter()
            .filter(|s| languages::family(&s.file) == family)
            .collect();
        let resolved = resolve_call(caller, call, &candidates);
        let exact = resolved.len() == 1;
        links.extend(resolved.into_iter().map(|target| Link {
            symbol: target.clone(),
            exact,
        }));
    }
    links
}

fn resolve_call<'a>(
    caller: &Symbol,
    call: &crate::types::codemap::CallRef,
    candidates: &'a [Symbol],
) -> Vec<&'a Symbol> {
    graph::resolve(caller, call, candidates)
}

fn leading_lines(source: &str, start: usize) -> Vec<String> {
    let Some(prefix) = source.get(..start) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for line in prefix.lines().rev().take(20) {
        let trimmed = line.trim_start();
        if trimmed.is_empty()
            || !["//", "/*", "*", "#[", "#", "@"]
                .iter()
                .any(|m| trimmed.starts_with(m))
        {
            break;
        }
        result.push(line.to_string());
    }
    result.reverse();
    result
}

impl CodeMapService {
    /// Opens a workspace and creates or loads the code map cache. Does not index yet.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, String> {
        let root = root.as_ref().to_path_buf();
        let cache_path = root.join(".praide/cache/codemap.json");
        let store = Store::open(&cache_path)?;
        Ok(Self { root, store })
    }

    /// Indexes the workspace: lists every project file (ignored folders and `.gitignore` excluded),
    /// parses the new or changed ones that have a grammar, and updates the store.
    pub fn index_workspace(
        &mut self,
        on_progress: &dyn Fn(IndexProgress),
    ) -> Result<IndexStats, String> {
        let started = std::time::Instant::now();
        let files = self.collect_files();
        info!(
            "codemap walk completed in {:?} ({} files)",
            started.elapsed(),
            files.len()
        );
        let total = files.len();
        let mut stats = IndexStats {
            scanned: total,
            ..Default::default()
        };

        let known = self.store.file_states()?;
        let mut present = HashSet::new();
        let mut extractor = Extractor::new();

        let parse_started = std::time::Instant::now();
        for (i, rel_path) in files.iter().enumerate() {
            if i % 25 == 0 {
                on_progress(IndexProgress { done: i, total });
            }
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            present.insert(rel.clone());
            let full = self.root.join(rel_path);
            self.index_file(&rel, &full, known.get(&rel), &mut extractor, &mut stats)?;
        }

        // Remove files no longer present
        stats.removed = self.store.retain_files(&present)?;
        stats.symbols = self.store.symbol_count()?;
        self.store.save()?;
        info!(
            "codemap parse/index completed in {:?}",
            parse_started.elapsed()
        );

        on_progress(IndexProgress { done: total, total });
        Ok(stats)
    }

    /// Updates the code map after file changes (created, modified, or deleted; files or whole folders).
    pub fn update_files(&mut self, paths: &[PathBuf]) -> Result<IndexStats, String> {
        let mut stats = IndexStats::default();
        let mut extractor = Extractor::new();
        let known = self.store.file_states()?;
        let gitignore = self.gitignore();

        for path in paths {
            let full = if path.is_absolute() {
                path.clone()
            } else {
                self.root.join(path)
            };
            // outside the workspace, or ignored: not ours
            let Ok(rel_path) = full.strip_prefix(&self.root) else {
                continue;
            };
            if is_ignored(&gitignore, rel_path, full.is_dir()) {
                continue;
            }
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            stats.scanned += 1;

            if !full.exists() {
                // deleted file, or a deleted / renamed folder
                stats.removed += self.store.remove_prefix(&rel)?;
                continue;
            }
            if !full.is_file() {
                continue;
            }
            self.index_file(&rel, &full, known.get(&rel), &mut extractor, &mut stats)?;
        }

        stats.symbols = self.store.symbol_count()?;
        self.store.save()?;
        Ok(stats)
    }

    /// Every file the walk finds, as paths relative to the root. Languages do not matter here.
    /// What is left out: hidden files and folders (`.git`, `.praide`, `.ide`...) and whatever `.gitignore` lists.
    fn collect_files(&self) -> Vec<PathBuf> {
        ignore::WalkBuilder::new(&self.root)
            .git_ignore(true)
            .require_git(false) // honor .gitignore even where there is no .git folder
            .git_global(false) // a user's global ignore file differs per machine, the map should not
            .build()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|e| {
                e.path()
                    .strip_prefix(&self.root)
                    .ok()
                    .map(Path::to_path_buf)
            })
            .collect()
    }

    /// Brings one file up to date in the store. Never fails because of the file itself
    /// (unreadable, not UTF-8...): such files are counted as skipped.
    fn index_file(
        &mut self,
        rel: &str,
        full: &Path,
        known: Option<&FileRecord>,
        extractor: &mut Extractor,
        stats: &mut IndexStats,
    ) -> Result<(), String> {
        let Ok((mtime_ms, size)) = get_file_info(full) else {
            stats.skipped += 1;
            return Ok(());
        };
        // Same mtime and size as last time: not even read. Unless the file was only listed because its parser
        // was missing, and that parser has been installed since.
        let waiting_for_parser =
            |k: &FileRecord| !k.parsed && k.lang != OTHER && languages::is_installed(&k.lang);
        if known.is_some_and(|k| k.mtime_ms == mtime_ms && k.size == size && !waiting_for_parser(k))
        {
            stats.unchanged += 1;
            return Ok(());
        }

        // No parser to use: list the file, never read it. A known language whose parser is not installed is
        // remembered (lang set, parsed false) so `missing_languages` can offer to install it.
        let lang = languages::detect(full).filter(|_| size as u64 <= MAX_PARSE_BYTES);
        let Some(lang) = lang.filter(|l| languages::is_installed(l)) else {
            let rec = FileRecord {
                path: rel.to_string(),
                lang: lang.unwrap_or(OTHER).to_string(),
                content_hash: String::new(),
                mtime_ms,
                size,
                parsed: false,
            };
            self.store.replace_file(&rec, &Extracted::default())?;
            stats.parsed += 1;
            return Ok(());
        };

        let Ok(source) = fs::read_to_string(full) else {
            stats.skipped += 1;
            return Ok(());
        };
        let rec = FileRecord {
            path: rel.to_string(),
            lang: lang.to_string(),
            content_hash: blake3::hash(source.as_bytes()).to_hex().to_string(),
            mtime_ms,
            size,
            parsed: true,
        };

        // touched, but the text is the same
        if known.is_some_and(|k| k.content_hash == rec.content_hash) {
            self.store.touch_file(&rec)?;
            stats.unchanged += 1;
            return Ok(());
        }

        match extractor.extract(lang, rel, &source) {
            Ok(parsed) => {
                self.store.replace_file(&rec, &parsed)?;
                stats.parsed += 1;
            }
            Err(_) => stats.skipped += 1,
        }
        Ok(())
    }

    /// Languages found in the workspace whose parser is not installed, most files first.
    pub fn missing_languages(&self) -> Result<Vec<MissingLanguage>, String> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for file in self.store.file_states()?.into_values() {
            if !file.parsed && file.lang != OTHER && !languages::is_installed(&file.lang) {
                *counts.entry(file.lang).or_default() += 1;
            }
        }
        let mut missing: Vec<MissingLanguage> = counts
            .into_iter()
            .map(|(name, files)| MissingLanguage { name, files })
            .collect();
        missing.sort_by(|a, b| b.files.cmp(&a.files).then_with(|| a.name.cmp(&b.name)));
        Ok(missing)
    }

    /// Parses the files that were waiting for these languages. Their parsers must already be installed.
    pub fn reindex_languages(&mut self, names: &[String]) -> Result<IndexStats, String> {
        let paths: Vec<PathBuf> = self
            .store
            .file_states()?
            .into_values()
            .filter(|f| !f.parsed && names.contains(&f.lang))
            .map(|f| self.root.join(&f.path))
            .collect();
        self.update_files(&paths)
    }

    /// The entire code map as a tree (files and symbols organized hierarchically).
    pub fn tree(&self) -> Result<TreeNode, String> {
        let file_states = self.store.file_states()?;
        let files: Vec<(String, String)> = file_states
            .into_iter()
            .map(|(path, rec)| (path, rec.lang))
            .collect();

        let root_name = self
            .root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace")
            .to_string();

        Ok(tree::build(&root_name, files, &|file| {
            self.store.symbols_for_file(file).unwrap_or_default()
        }))
    }

    /// All symbols (functions, methods, types...) defined in a file.
    pub fn symbols_in_file(&self, file: &str) -> Result<Vec<Symbol>, String> {
        self.store.symbols_for_file(file)
    }

    pub fn callees_of(&self, id: &str) -> Result<Vec<Link>, String> {
        let Some(caller) = self.store.symbol(id)? else {
            return Ok(Vec::new());
        };
        Ok(resolve_callees(&caller, &self.store.calls_of(id), |name| {
            self.store.callable_named(name)
        }))
    }

    /// All function calls to a function or method (its callers).
    pub fn callers_of(&self, id: &str) -> Result<Vec<Link>, String> {
        let target = self.store.symbol(id)?.ok_or("unknown symbol")?;
        if !target.kind.is_callable() {
            return Ok(Vec::new());
        }
        // Resolve against every function with this name, not only the target:
        // that is what tells `exact` (one candidate) from "could be any of several".
        let mut links: Vec<Link> = Vec::new();

        for call in self.store.calls_named(&target.name) {
            let Some(caller) = self.store.symbol(&call.from)? else {
                continue;
            };
            let caller_family = languages::family(&caller.file);
            if caller_family != languages::family(&target.file) {
                continue;
            }
            let named: Vec<Symbol> = self
                .store
                .callable_named(&target.name)
                .into_iter()
                .filter(|candidate| languages::family(&candidate.file) == caller_family)
                .collect();
            let found = resolve_call(&caller, &call, &named);
            if !found.iter().any(|s| s.id == target.id) {
                continue;
            }
            let exact = found.len() == 1;
            // one entry per caller, exact if any of its calls was unambiguous
            match links.iter_mut().find(|l| l.symbol.id == caller.id) {
                Some(existing) => existing.exact |= exact,
                None => links.push(Link {
                    symbol: caller,
                    exact,
                }),
            }
        }

        Ok(links)
    }

    /// Search for symbols by name, qualified name, or signature.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Symbol>, String> {
        self.store.search(query, limit)
    }

    pub fn find(&self, query: &str, limit: usize) -> Result<Vec<SymbolBrief>, String> {
        let needle = query.to_lowercase();
        let mut candidates = self.store.search_candidates(query, 500)?;
        candidates.sort_by_key(|s| {
            let name = s.name.to_lowercase();
            let qualified = s.qualified_name.to_lowercase();
            let rank = if name == needle { 0 }
                else if qualified == needle || qualified.ends_with(&format!("::{needle}")) { 1 }
                else if name.starts_with(&needle) { 2 }
                else if name.contains(&needle) { 3 }
                else { 4 };
            let test = s.file.to_lowercase().split('/').any(|part| part == "test" || part == "tests")
                || s.file.to_lowercase().contains("_test.")
                || s.file.to_lowercase().contains(".test.")
                || s.file.to_lowercase().contains(".spec.");
            (rank, s.name.len(), test, s.file.clone(), s.start_line)
        });
        Ok(candidates.iter().take(limit.clamp(1, 50)).map(SymbolBrief::from).collect())
    }

    pub fn outline(&self, target: OutlineTarget<'_>) -> Result<Outline, String> {
        let (file, symbols, fresh) = match target {
            OutlineTarget::File(file) => {
                let (symbols, _) = self.extract_current(file)?;
                let cached = self.store.symbols_for_file(file)?;
                let fresh = symbols.len() == cached.len()
                    && symbols.iter().all(|s| {
                        cached
                            .iter()
                            .any(|old| old.id == s.id && old.body_hash == s.body_hash)
                    });
                (file.to_string(), symbols, fresh)
            }
            OutlineTarget::Symbol(id) => {
                let Some(parent) = self.store.symbol(id)? else {
                    return Err(format!("not found: {id}"));
                };
                let (symbols, _) = self.extract_current(&parent.file)?;
                let cached = self.store.symbols_for_file(&parent.file)?;
                let fresh = symbols.len() == cached.len()
                    && symbols.iter().all(|s| {
                        cached
                            .iter()
                            .any(|old| old.id == s.id && old.body_hash == s.body_hash)
                    });
                let members = symbols
                    .into_iter()
                    .filter(|s| s.parent.as_deref() == Some(parent.qualified_name.as_str()))
                    .collect();
                (parent.file, members, fresh)
            }
        };
        let truncated = symbols.len() > 500;
        Ok(Outline {
            file,
            symbols: symbols.iter().take(500).map(SymbolBrief::from).collect(),
            fresh,
            truncated,
        })
    }

    fn extract_current(
        &self,
        file: &str,
    ) -> Result<(Vec<Symbol>, Vec<crate::types::codemap::CallRef>), String> {
        let path = Path::new(file);
        let full = self.root.join(path);
        if !full.exists() {
            return Err(format!("not found: {file}"));
        }
        let Some(lang) = languages::detect(path) else {
            return Err(format!("unsupported language: {file}"));
        };
        if !languages::is_installed(lang) {
            return Err(format!("unsupported language: {lang}"));
        }
        let source = fs::read_to_string(&full).map_err(|e| format!("io: {e}"))?;
        let extracted = Extractor::new()
            .extract(lang, file, &source)
            .map_err(|e| format!("unsupported language: {e}"))?;
        Ok((extracted.symbols, extracted.calls))
    }

    pub fn symbol_view(
        &self,
        target: SymbolTarget<'_>,
        include_leading: bool,
        include_links: bool,
        links_limit: usize,
    ) -> Result<SymbolView, String> {
        let cached = match target {
            SymbolTarget::Id(id) => match self.store.symbol(id)? {
                Some(symbol) => symbol,
                None => {
                    let (file, _) = id
                        .split_once("::")
                        .ok_or_else(|| format!("not found: {id}"))?;
                    self.extract_current(file)?
                        .0
                        .into_iter()
                        .find(|s| s.id == id)
                        .ok_or_else(|| format!("not found: {id}"))?
                }
            },
            SymbolTarget::Qualified {
                file,
                qualified_name,
            } => self
                .store
                .symbols_for_file(file)?
                .into_iter()
                .find(|s| s.qualified_name == qualified_name)
                .ok_or_else(|| format!("not found: {file}::{qualified_name}"))?,
        };
        let full = self.root.join(&cached.file);
        if !full.exists() {
            return Err(format!("not found: {}", cached.file));
        }
        let source = fs::read_to_string(full).map_err(|e| format!("io: {e}"))?;
        let Some(lang) = languages::detect(Path::new(&cached.file)) else {
            return Err(format!("unsupported language: {}", cached.file));
        };
        if !languages::is_installed(lang) {
            return Err(format!("unsupported language: {lang}"));
        }
        let extracted = Extractor::new()
            .extract(lang, &cached.file, &source)
            .map_err(|e| format!("unsupported language: {e}"))?;
        let current = extracted
            .symbols
            .iter()
            .find(|s| s.id == cached.id)
            .ok_or_else(|| format!("not found: {}", cached.id))?;
        let start = source[..current.start_byte.min(source.len())]
            .rfind('\n')
            .map_or(0, |i| i + 1);
        let raw = source.get(start..current.end_byte).unwrap_or("");
        let truncated = raw.chars().count() > 20_000;
        let body: String = raw.chars().take(20_000).collect();
        let leading = if include_leading {
            leading_lines(&source, start)
        } else {
            Vec::new()
        };
        let limit = links_limit.clamp(1, 25);
        let (callers, callees, external_calls, callers_total, callees_total, links_truncated) =
            if include_links && current.kind.is_callable() {
                let all_callers = self.callers_of(&cached.id)?;
                let all_callees = resolve_callees(
                    current,
                    &extracted
                        .calls
                        .iter()
                        .filter(|c| c.from == current.id)
                        .cloned()
                        .collect::<Vec<_>>(),
                    |name| {
                        let mut cached: Vec<Symbol> = self
                            .store
                            .callable_named(name)
                            .into_iter()
                            .filter(|s| s.file != cached.file)
                            .collect();
                        for fresh in &extracted.symbols {
                            if fresh.name == name
                                && fresh.kind.is_callable()
                                && !cached.iter().any(|s| s.id == fresh.id)
                            {
                                cached.push(fresh.clone());
                            }
                        }
                        cached
                    },
                );
                let mut external = Vec::new();
                for call in extracted.calls.iter().filter(|c| c.from == current.id) {
                    let mut candidates: Vec<Symbol> = self
                        .store
                        .callable_named(&call.name)
                        .into_iter()
                        .filter(|s| s.file != cached.file)
                        .collect();
                    candidates.extend(
                        extracted
                            .symbols
                            .iter()
                            .filter(|s| s.name == call.name && s.kind.is_callable())
                            .cloned(),
                    );
                    if resolve_call(current, call, &candidates).is_empty() {
                        let item = ExternalCall {
                            name: call.name.clone(),
                            qualifier: call.qualifier.clone(),
                        };
                        if !external.contains(&item) {
                            external.push(item);
                        }
                    }
                }
                let ct = all_callers.len();
                let et = all_callees.len();
                let truncated_links = ct > limit || et > limit || external.len() > 25;
                external.truncate(25);
                (
                    all_callers
                        .into_iter()
                        .take(limit)
                        .map(link_brief)
                        .collect(),
                    all_callees
                        .into_iter()
                        .take(limit)
                        .map(link_brief)
                        .collect(),
                    external,
                    ct,
                    et,
                    truncated_links,
                )
            } else {
                (Vec::new(), Vec::new(), Vec::new(), 0, 0, false)
            };
        Ok(SymbolView {
            symbol: SymbolBrief::from(current),
            source: body,
            leading,
            fresh: current.body_hash == cached.body_hash,
            truncated,
            callers,
            callees,
            callers_total,
            callees_total,
            external_calls,
            links_truncated,
        })
    }

    /// Get a symbol by its ID.
    pub fn symbol(&self, id: &str) -> Result<Option<Symbol>, String> {
        self.store.symbol(id)
    }

    /// Read the full source text of a symbol from disk.
    pub fn symbol_source(&self, symbol: &Symbol) -> Result<String, String> {
        let full_path = self.root.join(&symbol.file);
        let source = fs::read_to_string(&full_path)
            .map_err(|e| format!("failed to read {}: {}", symbol.file, e))?;
        let start = symbol.start_byte;
        let end = symbol.end_byte;
        if let Some(text) = source.get(start..end) {
            Ok(text.to_string())
        } else {
            Err(format!(
                "symbol range [{}, {}) out of bounds for file with {} bytes",
                start,
                end,
                source.len()
            ))
        }
    }
}

/// The workspace's ignore rules (`.gitignore` and `.git/info/exclude` at the root), read fresh on each call.
/// Used for watcher paths, which do not go through the walker. Nested `.gitignore` files are not read here.
impl CodeMapService {
    pub(crate) fn gitignore(&self) -> Gitignore {
        watcher_ignore(&self.root)
    }
}

pub(crate) fn watcher_ignore(root: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(root);
    let _ = builder.add(root.join(".gitignore")); // a missing file is fine
    let _ = builder.add(root.join(".git/info/exclude"));
    for pattern in [
        ".venv/",
        "venv/",
        "__pycache__/",
        ".mypy_cache/",
        ".pytest_cache/",
        ".ruff_cache/",
    ] {
        let _ = builder.add_line(None, pattern);
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Same rules as the walk: hidden (a `.something` part anywhere in the path) or matched by the ignore rules.
pub(crate) fn is_ignored(gitignore: &Gitignore, rel: &Path, is_dir: bool) -> bool {
    rel.components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        || gitignore
            .matched_path_or_any_parents(rel, is_dir)
            .is_ignore()
}

/// Get file metadata (mtime in ms, size in bytes).
fn get_file_info(path: &Path) -> Result<(i64, i64), String> {
    let metadata = fs::metadata(path).map_err(|e| format!("failed to stat: {}", e))?;
    let mtime = metadata
        .modified()
        .map_err(|e| format!("failed to get mtime: {}", e))?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("time error: {}", e))?
        .as_millis() as i64;
    Ok((mtime, metadata.len() as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::codemap::{CallKind, CallRef, Extracted, SymbolKind};

    fn stored_symbol(file: &str, name: &str, id: &str) -> Symbol {
        Symbol {
            id: id.into(),
            file: file.into(),
            kind: SymbolKind::Function,
            name: name.into(),
            qualified_name: name.into(),
            signature: String::new(),
            start_byte: 0,
            end_byte: 1,
            start_line: 1,
            end_line: 1,
            parent: None,
            body_hash: String::new(),
        }
    }

    fn add_record(svc: &mut CodeMapService, file: &str, symbols: Vec<Symbol>, calls: Vec<CallRef>) {
        svc.store
            .replace_file(
                &FileRecord {
                    path: file.into(),
                    lang: String::new(),
                    content_hash: String::new(),
                    mtime_ms: 0,
                    size: 0,
                    parsed: true,
                },
                &Extracted { symbols, calls },
            )
            .unwrap();
    }

    #[test]
    fn symbol_view_and_outline_report_missing_and_unsupported_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        add_record(&mut svc, "gone.ts", vec![stored_symbol("gone.ts", "item", "gone.ts::item")], vec![]);
        assert!(svc.symbol_view(SymbolTarget::Id("gone.ts::item"), false, false, 1).unwrap_err().starts_with("not found:"));
        assert!(svc.outline(OutlineTarget::File("gone.ts")).unwrap_err().starts_with("not found:"));

        fs::write(dir.path().join("notes.txt"), "hello").unwrap();
        add_record(&mut svc, "notes.txt", vec![stored_symbol("notes.txt", "item", "notes.txt::item")], vec![]);
        assert!(svc.symbol_view(SymbolTarget::Id("notes.txt::item"), false, false, 1).unwrap_err().starts_with("unsupported language:"));
        assert!(svc.outline(OutlineTarget::File("notes.txt")).unwrap_err().starts_with("unsupported language:"));
    }

    #[test]
    fn outline_caps_at_500_and_marks_truncated() {
        crate::services::codemap::languages::test_support::ensure("typescript");
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let source = (0..501).map(|i| format!("function item{i}() {{}}\n")).collect::<String>();
        fs::write(dir.path().join("many.ts"), &source).unwrap();
        let parsed = Extractor::new().extract("typescript", "many.ts", &source).unwrap();
        add_record(&mut svc, "many.ts", parsed.symbols, parsed.calls);
        let outline = svc.outline(OutlineTarget::File("many.ts")).unwrap();
        assert_eq!(outline.symbols.len(), 500);
        assert!(outline.truncated);
    }

    #[test]
    fn find_ranks_matches_and_applies_tie_breaks() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let mut exact = stored_symbol("z.ts", "Needle", "1"); exact.qualified_name = "Needle".into();
        let mut qualified = stored_symbol("a.ts", "other", "2"); qualified.qualified_name = "mod::needle".into();
        let prefix = stored_symbol("a.ts", "needles", "3");
        let substring = stored_symbol("a.ts", "xneedle", "4");
        let mut sig = stored_symbol("a.ts", "other", "5"); sig.signature = "fn needle_arg()".into();
        let mut qn = stored_symbol("a.ts", "other", "6"); qn.qualified_name = "mod::needle_tail".into();
        // Exact-name ties prefer shorter name, then production path, then file/line order.
        let mut tie_short = stored_symbol("tests/z.ts", "Needle", "7"); tie_short.qualified_name = "Needle".into();
        let mut tie_name = stored_symbol("a.ts", "NeedleLong", "8"); tie_name.qualified_name = "NeedleLong".into();
        tie_name.name = "Needle".into(); tie_name.qualified_name = "Needle".into(); tie_name.start_line = 2;
        tie_short.start_line = 1;
        for s in [sig, qn, substring, prefix, qualified, exact, tie_short, tie_name] {
            let file = s.file.clone(); add_record(&mut svc, &file, vec![s], vec![]);
        }
        let found = svc.find("needle", 50).unwrap();
        let ids = found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>();
        assert_eq!(&ids[..3], &["8", "1", "7"]);
        assert!(ids.iter().position(|id| *id == "2").unwrap() < ids.iter().position(|id| *id == "3").unwrap());
        assert!(ids.iter().position(|id| *id == "3").unwrap() < ids.iter().position(|id| *id == "4").unwrap());
        assert!(ids.iter().position(|id| *id == "4").unwrap() < ids.iter().position(|id| *id == "5" || *id == "6").unwrap());
        assert_eq!(svc.find("needle", 0).unwrap().len(), 1);
    }

    #[test]
    fn symbol_view_uses_fresh_source_and_callees_but_cached_callers() {
        crate::services::codemap::languages::test_support::ensure("typescript");
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let file = "src.ts";
        let indexed = "function oldTarget() {}\nexport function work() { oldTarget(); }\n";
        fs::write(dir.path().join(file), indexed).unwrap();
        let mut ex = Extractor::new();
        let parsed = ex.extract("typescript", file, indexed).unwrap();
        let work = parsed
            .symbols
            .iter()
            .find(|s| s.name == "work")
            .unwrap()
            .clone();
        let target = parsed
            .symbols
            .iter()
            .find(|s| s.name == "oldTarget")
            .unwrap()
            .clone();
        let caller = stored_symbol("caller.ts", "caller", "caller");
        add_record(&mut svc, file, parsed.symbols, parsed.calls);
        add_record(
            &mut svc,
            "caller.ts",
            vec![caller.clone()],
            vec![CallRef {
                from: caller.id.clone(),
                name: "work".into(),
                qualifier: None,
                kind: CallKind::Bare,
            }],
        );
        fs::write(
            dir.path().join(file),
            "function newTarget() {}\r\nexport function work() { newTarget(); }\r\n",
        )
        .unwrap();
        let view = svc
            .symbol_view(SymbolTarget::Id(&work.id), false, true, 25)
            .unwrap();
        assert!(!view.fresh);
        assert!(view.source.starts_with("export function work"));
        assert_eq!(view.callees.len(), 1);
        assert_eq!(view.callees[0].symbol.name, "newTarget");
        assert!(view.callers.iter().any(|l| l.symbol.id == caller.id));
        assert!(!view.callees.iter().any(|l| l.symbol.id == target.id));
        let round_trip = svc
            .symbol_view(
                SymbolTarget::Id(&view.callees[0].symbol.id),
                false,
                false,
                25,
            )
            .unwrap();
        assert_eq!(round_trip.symbol.id, view.callees[0].symbol.id);
    }

    #[test]
    fn source_and_outline_are_safe_for_unicode_crlf_and_stale_offsets() {
        crate::services::codemap::languages::test_support::ensure("typescript");
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let path = "a.ts";
        let source = "// λ\r\nclass Box {\r\n  run() {}\r\n}\r\n";
        fs::write(dir.path().join(path), source).unwrap();
        let mut ex = Extractor::new();
        let parsed = ex.extract("typescript", path, source).unwrap();
        let method = parsed
            .symbols
            .iter()
            .find(|s| s.name == "run")
            .unwrap()
            .clone();
        add_record(&mut svc, path, parsed.symbols, parsed.calls);
        let view = svc
            .symbol_view(SymbolTarget::Id(&method.id), true, true, 100)
            .unwrap();
        assert!(view.source.starts_with("  run"));
        assert!(view.leading.is_empty());
        assert!(view.callers.is_empty() && view.callees.is_empty());
        let outline = svc
            .outline(OutlineTarget::Symbol("a.ts::Box::class"))
            .unwrap();
        assert!(outline.symbols.iter().any(|s| s.id == method.id));
        let mut stale = method;
        stale.start_byte = 2;
        stale.end_byte = source.len() + 3;
        assert!(svc.symbol_source(&stale).is_err());
    }

    #[test]
    fn rust_impl_method_includes_attributes_and_doc_comments() {
        crate::services::codemap::languages::test_support::ensure("rust");
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let source =
            "struct Boxed;\nimpl Boxed {\n    /// docs\n    #[inline]\n    fn run(&self) {}\n}\n";
        fs::write(dir.path().join("a.rs"), source).unwrap();
        let parsed = Extractor::new().extract("rust", "a.rs", source).unwrap();
        let method = parsed
            .symbols
            .iter()
            .find(|s| s.name == "run")
            .unwrap()
            .clone();
        add_record(&mut svc, "a.rs", parsed.symbols, parsed.calls);
        let view = svc
            .symbol_view(SymbolTarget::Id(&method.id), true, false, 1)
            .unwrap();
        assert_eq!(view.leading, vec!["    /// docs", "    #[inline]"]);
    }

    #[test]
    fn symbol_view_reports_external_and_ambiguous_calls_with_caps_and_totals() {
        crate::services::codemap::languages::test_support::ensure("typescript");
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let source = "export function run() { foo(); mystery(); }\n";
        fs::write(dir.path().join("run.ts"), source).unwrap();
        let run_symbols = Extractor::new()
            .extract("typescript", "run.ts", source)
            .unwrap();
        let run = run_symbols
            .symbols
            .iter()
            .find(|s| s.name == "run")
            .unwrap()
            .clone();
        add_record(&mut svc, "run.ts", run_symbols.symbols, run_symbols.calls);
        let mut class_id = String::new();
        for (file, id) in [("one.ts", "one"), ("two.ts", "two")] {
            let code = "export function foo() {}\nexport class Box {}\n";
            fs::write(dir.path().join(file), code).unwrap();
            let parsed = Extractor::new().extract("typescript", file, code).unwrap();
            if id == "one" {
                class_id = parsed
                    .symbols
                    .iter()
                    .find(|s| s.name == "Box")
                    .unwrap()
                    .id
                    .clone();
            }
            add_record(&mut svc, file, parsed.symbols, parsed.calls);
        }
        let view = svc
            .symbol_view(SymbolTarget::Id(&run.id), false, true, 1)
            .unwrap();
        assert_eq!(view.callees_total, 2);
        assert_eq!(view.callees.len(), 1);
        assert!(!view.callees[0].exact);
        assert!(view.links_truncated);
        assert_eq!(
            view.external_calls,
            vec![ExternalCall {
                name: "mystery".into(),
                qualifier: None
            }]
        );
        let non_callable = svc
            .symbol_view(SymbolTarget::Id(&class_id), false, true, 0)
            .unwrap();
        assert!(non_callable.callers.is_empty() && non_callable.callees.is_empty());
        assert_eq!(non_callable.callers_total, 0);
        assert_eq!(non_callable.callees_total, 0);
    }

    #[test]
    fn call_resolution_stays_in_caller_language_family() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let caller = stored_symbol("src/main.rs", "caller", "caller");
        let rust_fn = stored_symbol("src/lib.rs", "run", "rust-run");
        let python_fn = stored_symbol("scripts/lib.py", "run", "python-run");
        add_record(
            &mut svc,
            "src/main.rs",
            vec![caller.clone()],
            vec![CallRef {
                from: caller.id.clone(),
                name: "run".into(),
                qualifier: None,
                kind: CallKind::Bare,
            }],
        );
        add_record(&mut svc, "src/lib.rs", vec![rust_fn.clone()], vec![]);
        add_record(&mut svc, "scripts/lib.py", vec![python_fn], vec![]);
        let links = svc.callees_of("caller").unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].symbol.id, rust_fn.id);
        assert!(links[0].exact);
    }

    #[test]
    fn call_resolution_keeps_candidates_in_shared_javascript_family() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let caller = stored_symbol("src/main.ts", "caller", "caller");
        add_record(
            &mut svc,
            "src/main.ts",
            vec![caller.clone()],
            vec![CallRef {
                from: caller.id.clone(),
                name: "run".into(),
                qualifier: None,
                kind: CallKind::Bare,
            }],
        );
        add_record(
            &mut svc,
            "src/lib.ts",
            vec![stored_symbol("src/lib.ts", "run", "ts-run")],
            vec![],
        );
        add_record(
            &mut svc,
            "src/legacy.js",
            vec![stored_symbol("src/legacy.js", "run", "js-run")],
            vec![],
        );
        let links = svc.callees_of("caller").unwrap();
        assert_eq!(links.len(), 2);
        assert!(links.iter().all(|link| !link.exact));
    }

    #[test]
    fn callers_of_stays_within_the_target_language_family() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let rust_caller = stored_symbol("src/main.rs", "caller", "rust-caller");
        let rust_run = stored_symbol("src/lib.rs", "run", "rust-run");
        let python_run = stored_symbol("scripts/lib.py", "run", "python-run");
        add_record(
            &mut svc,
            "src/main.rs",
            vec![rust_caller.clone()],
            vec![CallRef {
                from: rust_caller.id.clone(),
                name: "run".into(),
                qualifier: None,
                kind: CallKind::Bare,
            }],
        );
        add_record(&mut svc, "src/lib.rs", vec![rust_run.clone()], vec![]);
        add_record(&mut svc, "scripts/lib.py", vec![python_run.clone()], vec![]);

        let rust_callers = svc.callers_of(&rust_run.id).unwrap();
        assert!(rust_callers
            .iter()
            .any(|link| link.symbol.id == rust_caller.id));
        let python_callers = svc.callers_of(&python_run.id).unwrap();
        assert!(!python_callers
            .iter()
            .any(|link| link.symbol.id == rust_caller.id));
    }

    #[test]
    fn callers_of_includes_callers_from_the_shared_javascript_family() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let ts_caller = stored_symbol("src/main.ts", "ts_caller", "ts-caller");
        let js_caller = stored_symbol("src/main.js", "js_caller", "js-caller");
        let ts_run = stored_symbol("src/lib.ts", "run", "ts-run");
        let call = |caller: &Symbol| CallRef {
            from: caller.id.clone(),
            name: "run".into(),
            qualifier: None,
            kind: CallKind::Bare,
        };
        add_record(
            &mut svc,
            "src/main.ts",
            vec![ts_caller.clone()],
            vec![call(&ts_caller)],
        );
        add_record(
            &mut svc,
            "src/main.js",
            vec![js_caller.clone()],
            vec![call(&js_caller)],
        );
        add_record(&mut svc, "src/lib.ts", vec![ts_run.clone()], vec![]);

        let callers = svc.callers_of(&ts_run.id).unwrap();
        assert!(callers.iter().any(|link| link.symbol.id == ts_caller.id));
        assert!(callers.iter().any(|link| link.symbol.id == js_caller.id));
    }

    #[test]
    fn callers_of_excludes_files_without_a_language_family() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let unknown_caller = stored_symbol("src/main.unknownext", "caller", "unknown-caller");
        let rust_run = stored_symbol("src/lib.rs", "run", "rust-run");
        add_record(
            &mut svc,
            "src/main.unknownext",
            vec![unknown_caller.clone()],
            vec![CallRef {
                from: unknown_caller.id.clone(),
                name: "run".into(),
                qualifier: None,
                kind: CallKind::Bare,
            }],
        );
        add_record(&mut svc, "src/lib.rs", vec![rust_run.clone()], vec![]);

        let callers = svc.callers_of(&rust_run.id).unwrap();
        assert!(!callers
            .iter()
            .any(|link| link.symbol.id == unknown_caller.id));
    }

    fn write(dir: &tempfile::TempDir, rel: &str, text: &str) -> PathBuf {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn indexes_python_and_typescript_symbols_under_their_files() {
        let dir = tempfile::tempdir().unwrap();
        languages::test_support::ensure("python");
        languages::test_support::ensure("typescript");
        write(&dir, "src/app.py", "def py_func():\n    pass\n");
        write(&dir, "src/app.ts", "function tsFunc() {}\n");
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        svc.index_workspace(&|_| {}).unwrap();
        let TreeNode::Folder { children, .. } = svc.tree().unwrap() else {
            panic!()
        };
        let TreeNode::Folder { children, .. } = children
            .iter()
            .find(|n| matches!(n, TreeNode::Folder { path, .. } if path == "src"))
            .unwrap()
        else {
            panic!()
        };
        let file_symbols = |name: &str| -> Vec<(String, String)> {
            let TreeNode::File { path, symbols, .. } = children
                .iter()
                .find(|n| matches!(n, TreeNode::File { name: n, .. } if n == name))
                .unwrap()
            else {
                panic!()
            };
            symbols
                .iter()
                .map(|s| (path.clone(), s.name.clone()))
                .collect()
        };
        assert_eq!(
            file_symbols("app.py"),
            vec![("src/app.py".into(), "py_func".into())]
        );
        assert_eq!(
            file_symbols("app.ts"),
            vec![("src/app.ts".into(), "tsFunc".into())]
        );
    }

    fn open(dir: &tempfile::TempDir) -> CodeMapService {
        languages::test_support::ensure("rust");
        CodeMapService::open(dir.path()).unwrap()
    }

    fn find(svc: &CodeMapService, qualified: &str) -> String {
        svc.store
            .search(qualified, 50)
            .unwrap()
            .into_iter()
            .find(|s| s.qualified_name == qualified)
            .unwrap()
            .id
    }

    #[test]
    fn non_rust_call_edges_resolve_in_the_service() {
        languages::test_support::ensure("typescript");
        languages::test_support::ensure("python");
        for (file, source, caller_qn, target_qn) in [
            ("src/a.ts", "class C { method() { this.helper(); } helper() {} }", "C::method", "C::helper"),
            ("src/a.py", "class C:\n    def method(self):\n        self.helper()\n    def helper(self):\n        pass\n", "C::method", "C::helper"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write(&dir, file, source);
            let mut svc = open(&dir);
            svc.index_workspace(&|_| {}).unwrap();
            let target = find(&svc, target_qn);
            let callees = svc.callees_of(&find(&svc, caller_qn)).unwrap();
            assert_eq!(callees.first().map(|l| (l.exact, l.symbol.id.as_str())), Some((true, target.as_str())));
            assert!(svc.callers_of(&target).unwrap().iter().any(|l| l.symbol.qualified_name == caller_qn));
        }
    }

    #[test]
    fn lists_every_file_and_skips_ignored_folders() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir, "a.rs", "fn a() {}\nfn b() {}");
        write(&dir, "src/c.rs", "struct C;");
        write(&dir, "app.ts", "export function f() {}");
        write(&dir, "styles/main.scss", "a { b: c }");
        write(&dir, "node_modules/x/y.rs", "fn nope() {}");
        write(&dir, "target/gen.rs", "fn nope() {}");
        write(&dir, "dist/out.js", "nope");
        write(&dir, "ignored.rs", "fn nope() {}");
        write(&dir, ".hidden/h.rs", "fn nope() {}");
        write(
            &dir,
            ".gitignore",
            "node_modules/\ntarget/\ndist/\nignored.rs\n",
        );
        // no .git folder on purpose: .gitignore must work anyway

        let mut svc = open(&dir);
        let stats = svc.index_workspace(&|_| {}).unwrap();
        assert_eq!((stats.scanned, stats.symbols), (4, 4));
        assert!(svc.search("nope", 10).unwrap().is_empty());

        let TreeNode::Folder { children, .. } = svc.tree().unwrap() else {
            panic!()
        };
        let shape: Vec<String> = children
            .iter()
            .map(|n| match n {
                TreeNode::Folder { path, .. } => format!("dir:{path}"),
                TreeNode::File {
                    path,
                    lang,
                    symbols,
                    ..
                } => {
                    format!("file:{path}:{lang}:{}", symbols.len())
                }
            })
            .collect();
        assert_eq!(
            shape,
            [
                "dir:src",
                "dir:styles",
                "file:a.rs:rust:2",
                "file:app.ts:typescript:1"
            ]
        );
    }

    #[test]
    fn second_run_parses_nothing_and_edits_are_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(&dir, "a.rs", "fn a() {}");
        write(&dir, "notes.md", "# hi");
        let mut svc = open(&dir);
        svc.index_workspace(&|_| {}).unwrap();
        let again = svc.index_workspace(&|_| {}).unwrap();
        assert_eq!((again.parsed, again.unchanged), (0, 2));

        fs::write(&a, "fn a() {}\nfn b() {}").unwrap();
        let stats = svc.update_files(&[a]).unwrap();
        assert_eq!((stats.parsed, stats.symbols), (1, 2));
    }

    #[test]
    fn update_files_handles_delete_folder_delete_and_foreign_paths() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir, ".gitignore", "target/\nbuild/\n*.log\n");
        let a = write(&dir, "a.rs", "fn a() {}");
        write(&dir, "pkg/x.rs", "fn x() {}");
        write(&dir, "pkg/readme.md", "hi");
        let mut svc = open(&dir);
        svc.index_workspace(&|_| {}).unwrap();

        fs::remove_file(&a).unwrap();
        assert_eq!(svc.update_files(&[a]).unwrap().removed, 1);

        fs::remove_dir_all(dir.path().join("pkg")).unwrap();
        let s = svc.update_files(&[dir.path().join("pkg")]).unwrap();
        assert_eq!((s.removed, s.symbols), (2, 0));

        let s = svc
            .update_files(&[
                PathBuf::from("/tmp/elsewhere.rs"),
                dir.path().join("target/z.rs"),
            ])
            .unwrap();
        assert_eq!(s.scanned, 0);
    }

    #[test]
    fn update_files_does_not_parse_or_save_hidden_and_ignored_paths() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir, ".gitignore", "node_modules/\n");
        let hidden_python = write(&dir, ".venv/lib/hidden.py", "def hidden(): pass");
        let hidden_env = write(&dir, ".env", "SECRET=value");
        let cache = write(&dir, ".praide/cache/codemap.json", "not source");
        let workflow = write(&dir, ".praide/workflows/main.py", "def hidden(): pass");
        let task = write(&dir, ".praide/tasks/x.json", r#"{"title":"hidden"}"#);
        let git_head = write(&dir, ".git/HEAD", "ref: refs/heads/main");
        let git_object = write(&dir, ".git/objects/x.rs", "fn hidden() {}");
        let ignored = write(&dir, "node_modules/pkg/hidden.rs", "fn hidden() {}");
        let cache_path = dir.path().join(".praide/cache/codemap.json");
        let mut svc = CodeMapService::open(dir.path()).unwrap();
        let stats = svc
            .update_files(&[
                hidden_python,
                hidden_env,
                cache,
                workflow,
                task,
                git_head,
                git_object,
                ignored,
            ])
            .unwrap();
        assert_eq!(stats.scanned, 0);
        assert_eq!(stats.parsed, 0);
        assert_eq!(stats.skipped, 0);
        assert_eq!(stats.symbols, 0);
        assert!(svc.store.file_states().unwrap().is_empty());
        assert_eq!(fs::read_to_string(cache_path).unwrap(), "not source");
    }

    #[test]
    fn an_unreadable_file_does_not_abort_the_index() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir, "good.rs", "fn good() {}");
        fs::write(dir.path().join("bad.rs"), [0xff, 0xfe, 0x00, 0x80]).unwrap(); // not UTF-8
        let mut svc = open(&dir);
        let stats = svc.index_workspace(&|_| {}).unwrap();
        assert_eq!((stats.skipped, stats.symbols), (1, 1));
    }

    #[test]
    fn callers_are_not_exact_when_the_name_is_ambiguous() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir,
            "a.rs",
            "impl A { fn run(&self) {} }\nimpl B { fn run(&self) {} }\nfn go(x: A) { x.run(); }\nfn solo() { A::run(); }",
        );
        let mut svc = open(&dir);
        svc.index_workspace(&|_| {}).unwrap();
        let callers = svc.callers_of(&find(&svc, "B::run")).unwrap();
        let shape: Vec<_> = callers
            .iter()
            .map(|l| (l.symbol.name.as_str(), l.exact))
            .collect();
        assert_eq!(shape, [("go", false)]);

        let callers = svc.callers_of(&find(&svc, "A::run")).unwrap();
        let mut shape: Vec<_> = callers
            .iter()
            .map(|l| (l.symbol.name.as_str(), l.exact))
            .collect();
        shape.sort();
        assert_eq!(shape, [("go", false), ("solo", true)]);
    }

    #[test]
    fn watcher_paths_follow_the_same_ignore_rules() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir, ".gitignore", "target/\nbuild/\n*.log\n");
        write(&dir, "a.rs", "fn a() {}");
        let mut svc = open(&dir);
        svc.index_workspace(&|_| {}).unwrap();

        let paths = [
            write(&dir, "target/debug/gen.rs", "fn g() {}"),
            write(&dir, "build/out.rs", "fn o() {}"),
            write(&dir, "run.log", "text"),
            write(&dir, ".hidden/h.rs", "fn h() {}"),
            write(&dir, ".gitignore", "target/\nbuild/\n*.log\n"),
        ];
        let stats = svc.update_files(&paths).unwrap();
        assert_eq!((stats.scanned, stats.parsed, stats.symbols), (0, 0, 1));

        // a normal new file still goes through
        let ok = write(&dir, "src/new.rs", "fn n() {}");
        assert_eq!(svc.update_files(&[ok]).unwrap().parsed, 1);
    }

    #[test]
    fn a_language_without_its_parser_is_listed_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir, "main.zig", "pub fn main() void {}");
        write(&dir, "a.rs", "fn a() {}");
        let mut svc = open(&dir);
        svc.index_workspace(&|_| {}).unwrap();

        let missing = svc.missing_languages().unwrap();
        assert_eq!(
            missing,
            vec![MissingLanguage {
                name: "zig".into(),
                files: 1
            }]
        );
        let TreeNode::Folder { children, .. } = svc.tree().unwrap() else {
            panic!()
        };
        let shape: Vec<String> = children
            .iter()
            .map(|n| match n {
                TreeNode::File {
                    path,
                    lang,
                    symbols,
                    ..
                } => format!("{path}:{lang}:{}", symbols.len()),
                TreeNode::Folder { path, .. } => format!("dir:{path}"),
            })
            .collect();
        assert_eq!(shape, ["a.rs:rust:1", "main.zig:zig:0"]);

        // still reported on the next run, and nothing is downloaded or parsed
        assert_eq!(svc.index_workspace(&|_| {}).unwrap().parsed, 0);
        assert_eq!(svc.missing_languages().unwrap().len(), 1);
    }

    #[test]
    fn files_waiting_for_a_parser_are_parsed_once_it_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(&dir, "a.rs", "fn a() {}\nfn b() {}");
        let mut svc = open(&dir);
        // as if the file had been indexed before the rust parser existed
        let (mtime_ms, size) = get_file_info(&a).unwrap();
        let waiting = FileRecord {
            path: "a.rs".into(),
            lang: "rust".into(),
            content_hash: String::new(),
            mtime_ms,
            size,
            parsed: false,
        };
        svc.store
            .replace_file(&waiting, &Extracted::default())
            .unwrap();
        assert_eq!(svc.store.symbol_count().unwrap(), 0);

        // the parser is installed, so it is not "missing"; the file is picked up although mtime and size are unchanged
        assert!(svc.missing_languages().unwrap().is_empty());
        let stats = svc.reindex_languages(&["rust".to_string()]).unwrap();
        assert_eq!((stats.parsed, stats.symbols), (1, 2));
        assert_eq!(
            svc.reindex_languages(&["rust".to_string()]).unwrap().parsed,
            0
        ); // nothing left waiting

        // a plain index run does the same
        let mut again = open(&dir);
        again
            .store
            .replace_file(&waiting, &Extracted::default())
            .unwrap();
        assert_eq!(again.index_workspace(&|_| {}).unwrap().symbols, 2);
    }

    #[test]
    fn only_extractable_languages_can_be_installed() {
        assert!(languages::install(&["cobol".to_string()]).is_err());
    }
}
