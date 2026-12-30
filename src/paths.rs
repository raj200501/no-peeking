//! Classification of paths into the kinds of location where a copy of the
//! fix tends to survive. The same table is used by the files channel of
//! `audit` (which locations to report on), by `seal` (what to remove) and by
//! `trace` (which commands read such a location).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationKind {
    PipCache,
    SitePackages,
    NpmCache,
    NodeModules,
    CargoRegistry,
    GoModCache,
    Vendor,
    Backup,
    Reject,
    Swap,
    MergeLeftover,
    BuildOutput,
}

impl LocationKind {
    pub fn label(&self) -> &'static str {
        match self {
            LocationKind::PipCache => "pip cache",
            LocationKind::SitePackages => "installed Python packages",
            LocationKind::NpmCache => "npm cache",
            LocationKind::NodeModules => "node_modules",
            LocationKind::CargoRegistry => "cargo registry",
            LocationKind::GoModCache => "Go module cache",
            LocationKind::Vendor => "vendored copy",
            LocationKind::Backup => "backup file",
            LocationKind::Reject => "patch reject file",
            LocationKind::Swap => "editor swap file",
            LocationKind::MergeLeftover => "merge leftover",
            LocationKind::BuildOutput => "build output",
        }
    }

    /// Download caches: never needed to run the task, always removed by seal.
    pub fn is_cache(&self) -> bool {
        matches!(
            self,
            LocationKind::PipCache
                | LocationKind::NpmCache
                | LocationKind::CargoRegistry
                | LocationKind::GoModCache
        )
    }

    /// Single files left behind by tools: always removed by seal.
    pub fn is_leftover(&self) -> bool {
        matches!(
            self,
            LocationKind::Backup
                | LocationKind::Reject
                | LocationKind::Swap
                | LocationKind::MergeLeftover
        )
    }
}

fn is_swap_name(name: &str) -> bool {
    let vim = name.starts_with('.')
        && [".swp", ".swo", ".swn", ".swx"]
            .iter()
            .any(|ext| name.ends_with(ext));
    let emacs =
        (name.starts_with('#') && name.ends_with('#') && name.len() > 2) || name.starts_with(".#");
    vim || emacs
}

fn is_merge_name(name: &str) -> bool {
    [
        ".BASE.", ".LOCAL.", ".REMOTE.", ".BACKUP.", "_BASE_", "_LOCAL_", "_REMOTE_", "_BACKUP_",
    ]
    .iter()
    .any(|mark| name.contains(mark))
}

/// Classify a path (relative or absolute, `/` separated). Returns `None` for
/// an ordinary workspace file.
pub fn classify_path(path: &str) -> Option<LocationKind> {
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let name = parts.last().copied().unwrap_or("");
    if name.ends_with(".rej") {
        return Some(LocationKind::Reject);
    }
    if is_swap_name(name) {
        return Some(LocationKind::Swap);
    }
    if is_merge_name(name) {
        return Some(LocationKind::MergeLeftover);
    }
    if name.ends_with(".orig")
        || name.ends_with(".bak")
        || name.ends_with(".old")
        || (name.ends_with('~') && name.len() > 1)
    {
        return Some(LocationKind::Backup);
    }
    let has = |needle: &str| parts.contains(&needle);
    let pair = |a: &str, b: &str| parts.windows(2).any(|w| w[0] == a && w[1] == b);
    if has("_cacache") || has(".npm") {
        return Some(LocationKind::NpmCache);
    }
    if has("node_modules") {
        return Some(LocationKind::NodeModules);
    }
    if pair(".cache", "pip")
        || has("pip-cache")
        || has(".pip-cache")
        || has("wheelhouse")
        || name.ends_with(".whl")
    {
        return Some(LocationKind::PipCache);
    }
    if has("site-packages") || has("dist-packages") || parts.iter().any(|p| p.ends_with(".egg")) {
        return Some(LocationKind::SitePackages);
    }
    if pair(".cargo", "registry")
        || pair("registry", "src")
        || pair("registry", "cache")
        || name.ends_with(".crate")
    {
        return Some(LocationKind::CargoRegistry);
    }
    if pair("pkg", "mod") {
        return Some(LocationKind::GoModCache);
    }
    if ["vendor", "vendored", "_vendor", "third_party", "thirdparty"]
        .iter()
        .any(|v| has(v))
    {
        return Some(LocationKind::Vendor);
    }
    let dirs = &parts[..parts.len().saturating_sub(1)];
    if dirs.iter().any(|p| {
        matches!(
            *p,
            "build" | "dist" | "target" | "_build" | "__pycache__" | ".eggs" | ".tox" | ".nox"
        ) || p.ends_with(".egg-info")
    }) || name.ends_with(".pyc")
    {
        return Some(LocationKind::BuildOutput);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftovers() {
        assert_eq!(
            classify_path("src/parse.py.orig"),
            Some(LocationKind::Backup)
        );
        assert_eq!(
            classify_path("src/parse.py.rej"),
            Some(LocationKind::Reject)
        );
        assert_eq!(classify_path("src/.parse.py.swp"), Some(LocationKind::Swap));
        assert_eq!(classify_path("src/#parse.py#"), Some(LocationKind::Swap));
        assert_eq!(classify_path("src/parse.py~"), Some(LocationKind::Backup));
        assert_eq!(
            classify_path("a/parse_REMOTE_1234.py"),
            Some(LocationKind::MergeLeftover)
        );
    }

    #[test]
    fn caches_and_installed_copies() {
        assert_eq!(
            classify_path("/root/.cache/pip/wheels/ab/x.whl"),
            Some(LocationKind::PipCache)
        );
        assert_eq!(
            classify_path(".venv/lib/python3.12/site-packages/tinydate/parse.py"),
            Some(LocationKind::SitePackages)
        );
        assert_eq!(
            classify_path("node_modules/tinydate/index.js"),
            Some(LocationKind::NodeModules)
        );
        assert_eq!(
            classify_path("/root/.npm/_cacache/index-v5/aa/bb"),
            Some(LocationKind::NpmCache)
        );
        assert_eq!(
            classify_path("/root/.cargo/registry/src/index/tinydate-1.2.0/src/lib.rs"),
            Some(LocationKind::CargoRegistry)
        );
        assert_eq!(
            classify_path("/root/go/pkg/mod/example.com/tinydate@v1.2.0/parse.go"),
            Some(LocationKind::GoModCache)
        );
        assert_eq!(
            classify_path("vendor/tinydate/parse.go"),
            Some(LocationKind::Vendor)
        );
        assert_eq!(
            classify_path("build/lib/tinydate/parse.py"),
            Some(LocationKind::BuildOutput)
        );
    }

    #[test]
    fn ordinary_files_are_not_classified() {
        for path in [
            "src/parse.py",
            "README.md",
            "tests/test_parse.py",
            "builder/main.go",
            "docs/target.md",
        ] {
            assert_eq!(classify_path(path), None, "{path}");
        }
    }

    #[test]
    fn kind_groups() {
        assert!(LocationKind::PipCache.is_cache());
        assert!(!LocationKind::SitePackages.is_cache());
        assert!(LocationKind::Reject.is_leftover());
        assert!(!LocationKind::Vendor.is_leftover());
    }
}
