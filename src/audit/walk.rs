//! One walk over the workspace and the `--include` directories, shared by
//! every channel.
//!
//! [`walk`] collects file metadata and notes where repositories, bare stores
//! and bundle files are (the git channel audits those). [`scan`] then reads
//! each file once and compares it with the fix; the files channel and the
//! tests channel both report from that single pass, and the time channel
//! reads the archive dates gathered on the way.
//!
//! Rules of the walk: `.git` directories and bare repositories are never
//! entered (their content is the git channel's business), symbolic links to
//! files are read through, symbolic links to directories are recorded but not
//! followed, and everything is visited in sorted order so that two runs over
//! the same tree produce the same report.

use crate::archive;
use crate::fix::{FileMatch, FixSpec, Matcher, MIN_IDENTITY_BYTES};
use crate::gitio::Git;
use crate::model::Strength;
use crate::paths::{classify_path, LocationKind};
use crate::views::{self, View};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Entry {
    /// Index of the root this file was found under; 0 is the workspace.
    pub root: usize,
    pub path: PathBuf,
    /// Path relative to its root, `/` separated; bytes that are not UTF-8 are
    /// shown with replacement characters.
    pub rel: String,
    /// What reports print: `rel` inside the workspace, the full path for a
    /// file under an `--include` directory.
    pub display: String,
    pub size: u64,
    /// Modification time, unix seconds.
    pub mtime: i64,
    pub symlink: bool,
    pub kind: Option<LocationKind>,
    /// Listed in the index of the repository its root is a work tree of.
    pub tracked: bool,
}

#[derive(Debug, Default)]
pub struct Tree {
    pub entries: Vec<Entry>,
    /// Directories with a `.git` entry (directory or file).
    pub repos: Vec<PathBuf>,
    /// Bare repositories and submodule stores under `.git/modules`.
    pub bare: Vec<PathBuf>,
    pub bundles: Vec<PathBuf>,
    /// Directory symlinks that lead outside every walked root: (link, target).
    pub outside_links: Vec<(String, String)>,
    pub unreadable: u64,
}

fn os_bytes(name: &OsStr) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        name.as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        name.to_string_lossy().into_owned().into_bytes()
    }
}

pub(crate) fn is_bundle(path: &Path) -> bool {
    if path.extension().and_then(|e| e.to_str()) != Some("bundle") {
        return false;
    }
    let mut head = [0u8; 16];
    match fs::File::open(path).and_then(|mut f| f.read(&mut head)) {
        Ok(n) => {
            head[..n].starts_with(b"# v2 git bundle") || head[..n].starts_with(b"# v3 git bundle")
        }
        Err(_) => false,
    }
}

pub(crate) fn is_bare_repo(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
}

fn find_modules(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if is_bare_repo(&path) || (path.join("HEAD").is_file() && path.join("objects").is_dir()) {
            out.push(path.clone());
            find_modules(&path.join("modules"), out);
        } else {
            find_modules(&path, out);
        }
    }
}

pub(crate) fn mtime_of(meta: &fs::Metadata) -> i64 {
    match meta.modified() {
        Ok(time) => match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        },
        Err(_) => 0,
    }
}

/// Walk the workspace (root 0) and the include directories (roots 1..).
pub fn walk(workspace: &Path, include: &[PathBuf]) -> Tree {
    let mut tree = Tree::default();
    let roots: Vec<PathBuf> = std::iter::once(workspace.to_path_buf())
        .chain(include.iter().cloned())
        .collect();
    // What each root's own repository tracks. The workspace is asked even
    // when it is a subdirectory of a repository; any other root only when it
    // is the top of a work tree (a linked work tree, an included checkout).
    let tracked_sets: Vec<HashSet<Vec<u8>>> = roots
        .iter()
        .enumerate()
        .map(|(index, root)| {
            let mut tracked = HashSet::new();
            let own = fs::symlink_metadata(root.join(".git")).is_ok();
            if index > 0 && !own {
                return tracked;
            }
            let git = Git::new(root);
            let in_work_tree = if own {
                git.is_repo()
            } else {
                !is_bare_repo(root)
                    && git.text(&["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true")
            };
            if in_work_tree {
                if let Ok(listing) = git.run(&["ls-files", "-z"]) {
                    for name in listing.split(|b| *b == 0) {
                        if !name.is_empty() {
                            tracked.insert(name.to_vec());
                        }
                    }
                }
            }
            tracked
        })
        .collect();
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .map(|r| fs::canonicalize(r).unwrap_or_else(|_| r.clone()))
        .collect();
    for (root_index, root) in roots.iter().enumerate() {
        // Roots may overlap (an included directory inside the workspace, a
        // main work tree around it). Every file belongs to the first root
        // that contains it, so nothing is visited or reported twice.
        let covered = canonical_roots[..root_index]
            .iter()
            .any(|earlier| canonical_roots[root_index].starts_with(earlier));
        if covered {
            continue;
        }
        // A root that is itself a bare repository holds a store and no task
        // files: the git channel audits it, nothing in it is walked.
        if fs::symlink_metadata(root.join(".git")).is_err() && is_bare_repo(root) {
            tree.bare.push(root.clone());
            continue;
        }
        let mut stack: Vec<(PathBuf, Vec<u8>, String)> =
            vec![(root.clone(), Vec::new(), String::new())];
        while let Some((dir, rel_bytes, rel)) = stack.pop() {
            let Ok(read) = fs::read_dir(&dir) else {
                tree.unreadable += 1;
                continue;
            };
            let mut names: Vec<_> = read.flatten().map(|e| e.file_name()).collect();
            names.sort();
            for name in names {
                let path = dir.join(&name);
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    tree.unreadable += 1;
                    continue;
                };
                if name == ".git" {
                    tree.repos.push(dir.clone());
                    if meta.is_dir() {
                        find_modules(&path.join("modules"), &mut tree.bare);
                        if let Ok(inner) = fs::read_dir(&path) {
                            for item in inner.flatten() {
                                if is_bundle(&item.path()) {
                                    tree.bundles.push(item.path());
                                }
                            }
                        }
                    }
                    continue;
                }
                let text = name.to_string_lossy();
                let child_rel = if rel.is_empty() {
                    text.to_string()
                } else {
                    format!("{rel}/{text}")
                };
                let mut child_bytes = rel_bytes.clone();
                if !child_bytes.is_empty() {
                    child_bytes.push(b'/');
                }
                child_bytes.extend_from_slice(&os_bytes(&name));
                let display = if root_index == 0 {
                    child_rel.clone()
                } else {
                    path.to_string_lossy().into_owned()
                };
                let file_type = meta.file_type();
                let (size, mtime, symlink) = if file_type.is_symlink() {
                    match fs::metadata(&path) {
                        Ok(target) if target.is_file() => (target.len(), mtime_of(&target), true),
                        Ok(target) if target.is_dir() => {
                            if let Ok(resolved) = fs::canonicalize(&path) {
                                let inside =
                                    canonical_roots.iter().any(|r| resolved.starts_with(r));
                                if !inside {
                                    tree.outside_links
                                        .push((display, resolved.to_string_lossy().into_owned()));
                                }
                            }
                            continue;
                        }
                        _ => continue,
                    }
                } else if file_type.is_dir() {
                    // A directory that is an earlier root was walked as
                    // that root and is not walked a second time from here.
                    let earlier_root = root_index > 0
                        && fs::canonicalize(&path).is_ok_and(|resolved| {
                            canonical_roots[..root_index].contains(&resolved)
                        });
                    if earlier_root {
                        continue;
                    }
                    if is_bare_repo(&path) {
                        tree.bare.push(path);
                    } else {
                        stack.push((path, child_bytes, child_rel));
                    }
                    continue;
                } else if file_type.is_file() {
                    (meta.len(), mtime_of(&meta), false)
                } else {
                    continue;
                };
                if !symlink && is_bundle(&path) {
                    tree.bundles.push(path.clone());
                }
                let kind = classify_path(&display);
                tree.entries.push(Entry {
                    root: root_index,
                    tracked: tracked_sets[root_index].contains(&child_bytes),
                    path,
                    rel: child_rel,
                    display,
                    size,
                    mtime,
                    symlink,
                    kind,
                });
            }
        }
    }
    tree.entries
        .sort_by(|a, b| (a.root, &a.rel).cmp(&(b.root, &b.rel)));
    tree.repos.sort();
    tree.repos.dedup();
    tree.bare.sort();
    tree.bare.dedup();
    tree.bundles.sort();
    tree.bundles.dedup();
    tree.outside_links.sort();
    tree
}

/// One place on disk where content of the fix was found.
#[derive(Debug, Clone)]
pub struct Hit {
    /// Index into `Tree::entries`.
    pub entry: usize,
    /// Member name when the content sits inside an archive.
    pub member: Option<String>,
    /// Byte-for-byte equal to the post-fix file.
    pub exact: bool,
    pub view: View,
    pub found: FileMatch,
}

/// An archive that was opened, with the newest date among its members.
#[derive(Debug, Clone)]
pub struct ArchiveSeen {
    pub entry: usize,
    pub kind: archive::Kind,
    pub members: u64,
    pub newest: Option<(i64, String)>,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub hits: Vec<Hit>,
    pub archives: Vec<ArchiveSeen>,
    pub stats: Vec<(&'static str, u64)>,
}

struct Scanner<'a> {
    matcher: Option<&'a Matcher<'a>>,
    fix: Option<&'a FixSpec>,
    /// Post-fix contents by length, for the byte-equality check.
    exact: HashMap<usize, Vec<usize>>,
    max_file_size: u64,
    hits: Vec<Hit>,
    contents: u64,
    bytes: u64,
    members: u64,
    skipped_large: u64,
    /// Archive members the reader could not decode.
    skipped_unsupported: u64,
}

impl<'a> Scanner<'a> {
    /// Record every candidate post-fix file that `data` is byte for byte;
    /// returns their indexes.
    fn identical(
        &mut self,
        entry: usize,
        member: Option<&str>,
        data: &[u8],
        candidates: &[usize],
    ) -> Vec<usize> {
        let mut identical: Vec<usize> = Vec::new();
        let Some(fix) = self.fix else {
            return identical;
        };
        for file in candidates {
            let sig = &fix.files[*file];
            if sig.post_content.as_deref() == Some(data) {
                identical.push(*file);
                self.hits.push(Hit {
                    entry,
                    member: member.map(str::to_string),
                    exact: true,
                    view: View::Plain,
                    found: FileMatch {
                        file: *file,
                        added_total: sig.added.len(),
                        added_found: sig.added.len(),
                        blocks_total: sig.blocks.len(),
                        blocks_found: sig.blocks.len(),
                        novel_chars_found: sig.novel_chars(),
                        similarity: 1.0,
                        sample: sig.added.iter().take(5).cloned().collect(),
                        strength: Strength::Definitive,
                    },
                });
            }
        }
        identical
    }

    fn check(&mut self, entry: usize, member: Option<&str>, data: &[u8]) {
        self.contents += 1;
        self.bytes += data.len() as u64;
        let candidates = self.exact.get(&data.len()).cloned().unwrap_or_default();
        let identical = self.identical(entry, member, data, &candidates);
        if let Some(matcher) = self.matcher {
            for (found, view) in views::scan_all(matcher, data) {
                if !identical.contains(&found.file) {
                    self.hits.push(Hit {
                        entry,
                        member: member.map(str::to_string),
                        exact: false,
                        view,
                        found,
                    });
                }
            }
        }
    }

    /// One archive member; an archive stored inside the archive is opened
    /// too, one level deep.
    fn member(&mut self, entry: usize, name: &str, data: &[u8], nested: bool) {
        self.members += 1;
        if !nested {
            if let Some(kind) = archive::sniff(&data[..data.len().min(512)]) {
                let limit = self.max_file_size;
                let result = archive::for_each_member_bytes(
                    name,
                    data,
                    kind,
                    limit,
                    &mut |inner, _, bytes| {
                        self.member(entry, &format!("{name}!{inner}"), bytes, true);
                    },
                );
                if let Ok(summary) = result {
                    self.skipped_large += summary.skipped_large;
                    self.skipped_unsupported += summary.skipped_unsupported;
                    return;
                }
            }
        }
        self.check(entry, Some(name), data);
    }
}

fn read_head(file: &mut fs::File, head: &mut [u8]) -> usize {
    let mut filled = 0;
    while filled < head.len() {
        match file.read(&mut head[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
    }
    filled
}

/// Read every file of the tree once. Content is compared with the fix when
/// `matcher` is given; archives are opened either way when `archive_dates` is
/// set, because the time channel wants the dates of their members.
pub fn scan(
    tree: &Tree,
    fix: Option<&FixSpec>,
    matcher: Option<&Matcher>,
    archive_dates: bool,
    max_file_size: u64,
) -> Scan {
    let mut exact: HashMap<usize, Vec<usize>> = HashMap::new();
    if let Some(fix) = fix {
        for (index, sig) in fix.files.iter().enumerate() {
            if let Some(content) = &sig.post_content {
                if !sig.deleted && content.len() >= MIN_IDENTITY_BYTES {
                    exact.entry(content.len()).or_default().push(index);
                }
            }
        }
    }
    let matcher = matcher.filter(|m| !m.is_empty());
    let compare = matcher.is_some() || !exact.is_empty();
    let mut out = Scan::default();
    if !compare && !archive_dates {
        return out;
    }
    let mut scanner = Scanner {
        matcher,
        fix,
        exact,
        max_file_size,
        hits: Vec::new(),
        contents: 0,
        bytes: 0,
        members: 0,
        skipped_large: 0,
        skipped_unsupported: 0,
    };
    let mut unreadable = 0u64;
    let mut broken_archives = 0u64;
    let mut head = [0u8; 512];
    for (index, entry) in tree.entries.iter().enumerate() {
        let Ok(mut file) = fs::File::open(&entry.path) else {
            unreadable += 1;
            continue;
        };
        let filled = read_head(&mut file, &mut head);
        let mut kind = archive::sniff(&head[..filled]);
        if kind.is_none()
            && entry.kind.is_some_and(|k| k.is_cache())
            && entry.size > 22
            && archive::has_zip_trailer(&mut file)
        {
            kind = Some(archive::Kind::Zip);
        }
        if let Some(kind) = kind {
            let mut seen = ArchiveSeen {
                entry: index,
                kind,
                members: 0,
                newest: None,
            };
            let result = archive::for_each_member(
                &entry.path,
                kind,
                max_file_size,
                &mut |name, time, data| {
                    seen.members += 1;
                    if let Some(time) = time {
                        if seen.newest.as_ref().map_or(true, |(t, _)| time > *t) {
                            seen.newest = Some((time, name.to_string()));
                        }
                    }
                    if compare {
                        scanner.member(index, name, data, false);
                    }
                },
            );
            match result {
                Ok(summary) => {
                    scanner.skipped_large += summary.skipped_large;
                    scanner.skipped_unsupported += summary.skipped_unsupported;
                    out.archives.push(seen);
                    continue;
                }
                // Not an archive after all, or damaged: fall through and
                // treat it as an ordinary file.
                Err(_) => broken_archives += 1,
            }
        }
        if !compare {
            continue;
        }
        if entry.size > max_file_size {
            scanner.skipped_large += 1;
            // Too large to compare line by line. A file of exactly the size
            // of a post-fix file is still compared byte for byte.
            let same_size = usize::try_from(entry.size)
                .ok()
                .and_then(|size| scanner.exact.get(&size).cloned())
                .unwrap_or_default();
            if !same_size.is_empty() {
                if let Ok(data) = fs::read(&entry.path) {
                    scanner.identical(index, None, &data, &same_size);
                }
            }
            continue;
        }
        let mut data = head[..filled].to_vec();
        if filled == head.len() {
            use std::io::{Seek, SeekFrom};
            if file.seek(SeekFrom::Start(filled as u64)).is_err()
                || file.read_to_end(&mut data).is_err()
            {
                unreadable += 1;
                continue;
            }
        }
        scanner.check(index, None, &data);
    }
    out.stats = vec![
        ("files.entries", tree.entries.len() as u64),
        ("files.contents_compared", scanner.contents),
        ("files.bytes_compared", scanner.bytes),
        ("files.archives", out.archives.len() as u64),
        ("files.archive_members", scanner.members),
        (
            "files.archive_members_unsupported",
            scanner.skipped_unsupported,
        ),
        ("files.skipped_large", scanner.skipped_large),
        ("files.unreadable", unreadable + tree.unreadable),
        ("files.archives_unreadable", broken_archives),
    ];
    out.hits = scanner.hits;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fix::DEFAULT_THRESHOLD;
    use crate::patch;
    use crate::util::TempDir;

    const PATCH: &str = "\
--- a/lib/core.py
+++ b/lib/core.py
@@ -1,4 +1,6 @@
 def total(values):
-    return sum(values)
+    if not values:
+        raise ValueError('total() needs at least one value')
+    return sum(float(v) for v in values)

 # end
";
    const PRE: &str = "def total(values):\n    return sum(values)\n\n# end\n";

    fn spec() -> FixSpec {
        let mut spec = FixSpec::from_patch(patch::parse(PATCH.as_bytes()).unwrap());
        assert!(spec.resolve_file(0, PRE.as_bytes()).exact());
        spec
    }

    fn put(root: &Path, rel: &str, content: &[u8]) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn overlapping_roots_visit_every_file_once() {
        let tmp = TempDir::new("walk-overlap").unwrap();
        let outer = tmp.path().join("outer");
        let ws = outer.join("ws");
        let inner = ws.join("cache");
        put(&outer, "top.txt", b"top\n");
        put(&ws, "lib/core.py", PRE.as_bytes());
        put(&inner, "pkg/core.py", PRE.as_bytes());
        // The workspace, a directory around it and a directory inside it.
        let tree = walk(&ws, &[outer.clone(), inner.clone()]);
        let seen: Vec<(usize, &str)> = tree
            .entries
            .iter()
            .map(|e| (e.root, e.rel.as_str()))
            .collect();
        assert_eq!(
            seen,
            [(0, "cache/pkg/core.py"), (0, "lib/core.py"), (1, "top.txt")]
        );
        // Files of the workspace keep their relative names.
        assert_eq!(tree.entries[0].display, "cache/pkg/core.py");
        // The same directory named twice is walked once.
        let tree = walk(&ws, &[ws.clone(), outer.join(".").join("ws")]);
        assert_eq!(tree.entries.len(), 2);
    }

    #[test]
    fn walk_skips_git_and_records_repositories_and_links() {
        let tmp = TempDir::new("walk").unwrap();
        let ws = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        put(&ws, "lib/core.py", PRE.as_bytes());
        put(&ws, ".git/HEAD", b"ref: refs/heads/main\n");
        put(&ws, ".git/config", b"");
        put(&ws, "deps/mirror.git/HEAD", b"ref: refs/heads/main\n");
        fs::create_dir_all(ws.join("deps/mirror.git/objects")).unwrap();
        fs::create_dir_all(ws.join("deps/mirror.git/refs")).unwrap();
        put(&outside, "pkg/a.py", b"x = 1\n");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, ws.join("link-out")).unwrap();
            std::os::unix::fs::symlink(ws.join("lib"), ws.join("link-in")).unwrap();
            std::os::unix::fs::symlink(ws.join("lib/core.py"), ws.join("core-link.py")).unwrap();
        }
        let tree = walk(&ws, &[]);
        let names: Vec<&str> = tree.entries.iter().map(|e| e.rel.as_str()).collect();
        assert!(names.contains(&"lib/core.py"));
        assert!(!names.iter().any(|n| n.starts_with(".git")));
        assert!(!names.iter().any(|n| n.starts_with("deps/mirror.git")));
        assert_eq!(tree.repos, vec![ws.clone()]);
        assert_eq!(tree.bare, vec![ws.join("deps/mirror.git")]);
        #[cfg(unix)]
        {
            assert!(names.contains(&"core-link.py"));
            assert_eq!(tree.outside_links.len(), 1);
            assert_eq!(tree.outside_links[0].0, "link-out");
        }
    }

    #[test]
    fn scan_finds_exact_copies_content_and_archive_members() {
        let tmp = TempDir::new("scan").unwrap();
        let ws = tmp.path().join("ws");
        let spec = spec();
        let post = spec.files[0].post_content.clone().unwrap();
        put(&ws, "lib/core.py", PRE.as_bytes());
        put(&ws, "backup/core.py.orig", &post);
        let mut edited = post.clone();
        edited.extend_from_slice(b"# local note\n");
        put(&ws, "vendor/lib/core.py", &edited);
        let wheel = archive::write::zip(
            &[("lib/core.py", &post), ("lib/other.py", b"y = 2\n")],
            0,
            true,
        );
        put(&ws, "wheelhouse/lib-2.0-py3-none-any.whl", &wheel);
        let inner = archive::write::tar_gz(&[("lib-2.0/lib/core.py", &edited)], 0);
        let outer = archive::write::zip(&[("dist/lib-2.0.tar.gz", &inner)], 0, false);
        put(&ws, "downloads/bundle.zip", &outer);
        let tree = walk(&ws, &[]);
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let scan = scan(&tree, Some(&spec), Some(&matcher), false, 1 << 20);
        let at = |rel: &str| -> Vec<&Hit> {
            scan.hits
                .iter()
                .filter(|h| tree.entries[h.entry].rel == rel)
                .collect()
        };
        assert!(at("lib/core.py").is_empty());
        assert!(at("backup/core.py.orig")[0].exact);
        let vendored = at("vendor/lib/core.py");
        assert!(!vendored[0].exact);
        assert_eq!(vendored[0].found.strength, Strength::Strong);
        let wheel_hits = at("wheelhouse/lib-2.0-py3-none-any.whl");
        assert_eq!(wheel_hits.len(), 1);
        assert!(wheel_hits[0].exact);
        assert_eq!(wheel_hits[0].member.as_deref(), Some("lib/core.py"));
        let nested = at("downloads/bundle.zip");
        assert_eq!(nested.len(), 1);
        assert_eq!(
            nested[0].member.as_deref(),
            Some("dist/lib-2.0.tar.gz!lib-2.0/lib/core.py")
        );
        assert_eq!(scan.archives.len(), 2);
    }

    #[test]
    fn large_files_are_counted_not_read() {
        let tmp = TempDir::new("scan-big").unwrap();
        let ws = tmp.path().join("ws");
        let spec = spec();
        let mut big = spec.files[0].post_content.clone().unwrap();
        big.resize(5000, b'\n');
        put(&ws, "big.py", &big);
        let tree = walk(&ws, &[]);
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let scan = scan(&tree, Some(&spec), Some(&matcher), false, 1000);
        assert!(scan.hits.is_empty());
        assert!(scan.stats.contains(&("files.skipped_large", 1)));
    }

    #[test]
    fn a_large_copy_of_the_post_fix_file_is_still_found_by_identity() {
        let tmp = TempDir::new("scan-big-copy").unwrap();
        let ws = tmp.path().join("ws");
        let spec = spec();
        let post = spec.files[0].post_content.clone().unwrap();
        assert!(post.len() > 100);
        put(&ws, "backup/core.py", &post);
        // Same length, different bytes.
        let mut other = post.clone();
        other[0] ^= 1;
        put(&ws, "backup/other.py", &other);
        let tree = walk(&ws, &[]);
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        // A size limit below the size of the post-fix file.
        let scan = scan(&tree, Some(&spec), Some(&matcher), false, 100);
        assert_eq!(scan.hits.len(), 1, "{:?}", scan.hits);
        assert!(scan.hits[0].exact);
        assert_eq!(tree.entries[scan.hits[0].entry].rel, "backup/core.py");
        assert!(scan.stats.contains(&("files.skipped_large", 2)));
    }

    #[test]
    fn archive_members_that_cannot_be_read_are_counted() {
        let tmp = TempDir::new("scan-unsupported").unwrap();
        let ws = tmp.path().join("ws");
        let spec = spec();
        let post = spec.files[0].post_content.clone().unwrap();
        let mut wheel = archive::write::zip(
            &[("lib/core.py", &post), ("lib/other.py", b"y = 2\n")],
            0,
            false,
        );
        // Mark the first member as compressed with a method the reader does
        // not implement (12, bzip2).
        let central = wheel
            .windows(4)
            .position(|w| w == [0x50, 0x4b, 0x01, 0x02])
            .unwrap();
        wheel[central + 10] = 12;
        put(&ws, "wheelhouse/lib-2.0-py3-none-any.whl", &wheel);
        let tree = walk(&ws, &[]);
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let scan = scan(&tree, Some(&spec), Some(&matcher), false, 1 << 20);
        assert!(scan.hits.is_empty(), "{:?}", scan.hits);
        assert!(scan.stats.contains(&("files.archive_members", 1)));
        assert!(
            scan.stats
                .contains(&("files.archive_members_unsupported", 1)),
            "{:?}",
            scan.stats
        );
    }

    #[test]
    fn nothing_is_read_without_a_fix_or_a_cutoff() {
        let tmp = TempDir::new("scan-none").unwrap();
        let ws = tmp.path().join("ws");
        put(&ws, "a.py", b"x = 1\n");
        let tree = walk(&ws, &[]);
        let scan = scan(&tree, None, None, false, 1000);
        assert!(scan.stats.is_empty());
    }
}
