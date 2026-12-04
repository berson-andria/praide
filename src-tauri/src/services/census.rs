//! Which kinds of files a folder holds: counts per file extension and per special file name.
//! Used to show only the languages that matter in the open folder. It walks the tree itself (it does
//! not wait for the code map), honors `.gitignore` and `.ignore`, skips build and dependency folders,
//! and stops early on a huge tree, so it always answers quickly.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use ignore::WalkBuilder;
use serde::Serialize;

/// Folders that hold dependencies or build output, not the user's own files.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".tox",
    "dist",
    "build",
    ".angular",
    ".next",
    ".cache",
];
const MAX_FILES: usize = 100_000;
const MAX_TIME: Duration = Duration::from_secs(3);

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Census {
    /// File counts by extension, lowercase, without the dot (`ts`, `rs`).
    pub extensions: BTreeMap<String, u32>,
    /// File counts by exact name, for files with no extension (`Dockerfile`, `Makefile`) and files
    /// named like a Dockerfile (`Dockerfile.dev`).
    pub filenames: BTreeMap<String, u32>,
    pub files: u32,
    /// The walk stopped early (too many files, or too slow): the counts are partial.
    pub truncated: bool,
}

pub fn scan(root: &Path) -> Result<Census, String> {
    scan_with(root, MAX_FILES, MAX_TIME)
}

fn scan_with(root: &Path, max_files: usize, max_time: Duration) -> Result<Census, String> {
    if !root.is_dir() {
        return Err(format!("not a folder: {}", root.display()));
    }
    let started = Instant::now();
    let walker = WalkBuilder::new(root)
        .hidden(false) // `.github/workflows/ci.yml` is a YAML file the user cares about
        .require_git(false) // honor .gitignore even in a folder that is not a repository
        .follow_links(false)
        .filter_entry(|entry| {
            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            !(is_dir
                && entry.depth() > 0
                && SKIP_DIRS.contains(&entry.file_name().to_string_lossy().as_ref()))
        })
        .build();

    let mut census = Census::default();
    for entry in walker {
        let Ok(entry) = entry else { continue }; // an unreadable entry is skipped
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        census.files += 1;
        let name = entry.file_name().to_string_lossy();
        match Path::new(entry.file_name())
            .extension()
            .and_then(|e| e.to_str())
        {
            Some(ext) => {
                *census
                    .extensions
                    .entry(ext.to_ascii_lowercase())
                    .or_default() += 1
            }
            None => *census.filenames.entry(name.to_string()).or_default() += 1,
        }
        if name.len() > 10 && name.to_ascii_lowercase().starts_with("dockerfile.") {
            *census.filenames.entry(name.to_string()).or_default() += 1;
        }
        if census.files as usize >= max_files || started.elapsed() > max_time {
            census.truncated = true;
            break;
        }
    }
    Ok(census)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(root: &Path, relative: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }

    #[test]
    fn counts_extensions_case_insensitively_and_special_names() {
        let dir = tempfile::tempdir().unwrap();
        for f in [
            "src/a.ts",
            "src/b.TS",
            "src/c.rs",
            "Dockerfile",
            "docker/Dockerfile.dev",
            "Makefile",
            "README.md",
        ] {
            touch(dir.path(), f);
        }
        let census = scan(dir.path()).unwrap();
        assert_eq!(census.extensions["ts"], 2);
        assert_eq!(census.extensions["rs"], 1);
        assert_eq!(census.extensions["md"], 1);
        assert_eq!(census.filenames["Dockerfile"], 1);
        assert_eq!(census.filenames["Makefile"], 1);
        assert_eq!(
            census.filenames["Dockerfile.dev"], 1,
            "Dockerfile.dev is also recorded by name"
        );
        assert_eq!(census.files, 7);
        assert!(!census.truncated);
    }

    #[test]
    fn skips_dependency_and_build_folders_but_not_hidden_source_folders() {
        let dir = tempfile::tempdir().unwrap();
        for f in [
            "node_modules/pkg/index.js",
            "target/debug/x.rs",
            ".git/hooks/pre-commit.sample",
            "dist/main.js",
            "a/node_modules/deep.js",
            ".venv/lib/site.py",
            ".github/workflows/ci.yml",
            "src/main.rs",
        ] {
            touch(dir.path(), f);
        }
        let census = scan(dir.path()).unwrap();
        assert_eq!(census.extensions.get("js"), None);
        assert_eq!(census.extensions.get("py"), None);
        assert_eq!(
            census.extensions["yml"], 1,
            "hidden folders such as .github are scanned"
        );
        assert_eq!(census.extensions["rs"], 1);
        assert_eq!(census.files, 2);
    }

    #[test]
    fn honors_ignore_files_even_without_a_git_repository() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".gitignore"), "generated/\n*.log\n").unwrap();
        for f in ["generated/big.ts", "src/a.ts", "run.log"] {
            touch(dir.path(), f);
        }
        let census = scan(dir.path()).unwrap();
        assert_eq!(census.extensions["ts"], 1);
        assert_eq!(census.extensions.get("log"), None);
    }

    #[test]
    fn stops_early_on_a_huge_tree_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..50 {
            touch(dir.path(), &format!("f{i}.ts"));
        }
        let census = scan_with(dir.path(), 10, MAX_TIME).unwrap();
        assert!(census.truncated);
        assert_eq!(census.files, 10);
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        assert!(scan(Path::new("/definitely/not/a/folder")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symbolic_links_out_of_the_folder() {
        let outside = tempfile::tempdir().unwrap();
        touch(outside.path(), "secret/x.py");
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        touch(dir.path(), "a.rs");
        let census = scan(dir.path()).unwrap();
        assert_eq!(census.extensions.get("py"), None);
        assert_eq!(census.files, 1);
    }

    /// Timing on a big tree: 60 000 files in 3 000 folders.
    #[test]
    #[ignore = "creates 60 000 files"]
    fn a_large_tree_is_scanned_quickly() {
        let dir = tempfile::tempdir().unwrap();
        for d in 0..3000 {
            let folder = dir.path().join(format!("pkg{}/sub{}", d / 100, d % 100));
            fs::create_dir_all(&folder).unwrap();
            for f in 0..20 {
                fs::write(
                    folder.join(format!("f{f}.{}", ["ts", "rs", "py", "yaml"][f % 4])),
                    "",
                )
                .unwrap();
            }
        }
        let started = Instant::now();
        let census = scan(dir.path()).unwrap();
        println!("scanned {} files in {:?}", census.files, started.elapsed());
        assert_eq!(census.files, 60_000);
        assert!(!census.truncated);
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
