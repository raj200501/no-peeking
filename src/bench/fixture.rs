//! Deterministic synthetic repositories for tests and benchmarks.
//!
//! The upstream repository is a small date-handling library with a linear
//! history written through `git fast-import`: filler commits, the commit the
//! task starts from (`base`), an ordinary bug fix (`fix`, a leap-year rule and
//! an error message, plus a new regression test) and later unrelated commits.
//! Every date, name and byte is fixed, so object ids are reproducible.

use crate::gitio::harden;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

/// 2023-11-14T22:13:20Z, the date of the first commit.
pub const T0: i64 = 1_700_000_000;
pub const PATCHED_FILE: &str = "tinydate/parse.py";
pub const TEST_FILE: &str = "tests/test_leap_years.py";

#[derive(Debug, Clone)]
pub struct UpstreamSpec {
    pub seed: u64,
    /// Filler commits before the base commit.
    pub history: usize,
    /// Commits after the fix.
    pub later: usize,
    /// Number of distinct filler files touched round-robin.
    pub filler_files: usize,
}

impl Default for UpstreamSpec {
    fn default() -> Self {
        UpstreamSpec {
            seed: 7,
            history: 12,
            later: 4,
            filler_files: 6,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Upstream {
    pub dir: PathBuf,
    /// Parent of the fix: the commit a task workspace checks out.
    pub base: String,
    pub fix: String,
    pub tip: String,
    pub base_time: i64,
    pub fix_time: i64,
    /// A cutoff between the base commit and the fix.
    pub cutoff: i64,
    /// The code change of the fix as a unified diff.
    pub fix_patch: Vec<u8>,
    /// The regression test added by the fix, as a unified diff.
    pub tests_patch: Vec<u8>,
    pub pre_content: Vec<u8>,
    pub post_content: Vec<u8>,
    pub test_content: Vec<u8>,
}

/// Run git in `dir` with a fixed identity and date, isolated from user config.
pub fn git_at(dir: &Path, time: i64, args: &[&str]) -> Result<String, String> {
    git_input(dir, time, args, None)
}

pub fn git_input(
    dir: &Path,
    time: i64,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<String, String> {
    use std::io::Write;
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    harden(&mut cmd);
    let date = format!("{time} +0000");
    cmd.env("GIT_AUTHOR_NAME", "Dev One")
        .env("GIT_AUTHOR_EMAIL", "dev.one@example.com")
        .env("GIT_COMMITTER_NAME", "Dev One")
        .env("GIT_COMMITTER_EMAIL", "dev.one@example.com")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
    if let Some(bytes) = input {
        let mut stdin = child.stdin.take().expect("stdin is piped");
        stdin.write_all(bytes).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git {} (in {}): {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Write a file, creating parent directories, with a fixed modification time.
pub fn write_file(root: &Path, rel: &str, content: &[u8], mtime: i64) -> Result<(), String> {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, content).map_err(|e| format!("{}: {e}", path.display()))?;
    set_mtime(&path, mtime)
}

pub fn set_mtime(path: &Path, mtime: i64) -> Result<(), String> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime.max(0) as u64))
        .map_err(|e| e.to_string())
}

/// Set the modification time of every file outside `.git`.
pub fn set_tree_mtime(root: &Path, mtime: i64) -> Result<(), String> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let path = entry.path();
            if entry.file_name() == ".git" {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                set_mtime(&path, mtime)?;
            }
        }
    }
    Ok(())
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[(self.next() % items.len() as u64) as usize]
    }
}

const WORDS: &[&str] = &[
    "offset", "window", "epoch", "ordinal", "weekday", "quarter", "fiscal", "locale", "calendar",
    "interval", "boundary", "tick", "period", "cycle", "anchor", "span", "phase", "segment",
];

fn filler(rng: &mut Rng, index: usize) -> String {
    let mut out = format!("\"\"\"Lookup table {index}.\"\"\"\n\n");
    for row in 0..24 {
        let a = rng.pick(WORDS);
        let b = rng.pick(WORDS);
        out.push_str(&format!(
            "{}_{}_{} = {}\n",
            a.to_uppercase(),
            b.to_uppercase(),
            row,
            rng.next() % 100_000
        ));
    }
    out
}

pub(crate) fn parse_py(stage: u8) -> String {
    // stage 0: first version, 1: base (pre-fix), 2: fixed, 3: fixed plus a later addition
    let mut out = String::from(
        "\"\"\"Parsing of ISO-like calendar dates.\"\"\"\n\nfrom tinydate.errors import DateError\n\nDAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]\n\n\ndef is_leap_year(year):\n",
    );
    if stage >= 2 {
        out.push_str("    if year % 400 == 0:\n        return True\n    if year % 100 == 0:\n        return False\n");
    }
    out.push_str("    return year % 4 == 0\n\n\ndef days_in_month(year, month):\n    if month == 2 and is_leap_year(year):\n        return 29\n    return DAYS_IN_MONTH[month - 1]\n\n\ndef parse_date(text):\n    \"\"\"Parse 'YYYY-MM-DD' into a (year, month, day) tuple.\"\"\"\n    parts = text.strip().split(\"-\")\n    if len(parts) != 3:\n        raise DateError(\"expected YYYY-MM-DD, got %r\" % text)\n    year, month, day = (int(part) for part in parts)\n");
    if stage >= 1 {
        out.push_str("    if not 1 <= month <= 12:\n        raise DateError(\"month out of range: %d\" % month)\n    if not 1 <= day <= days_in_month(year, month):\n");
        if stage >= 2 {
            out.push_str("        raise DateError(\"day out of range for %04d-%02d: %d\" % (year, month, day))\n");
        } else {
            out.push_str("        raise DateError(\"day out of range: %d\" % day)\n");
        }
    }
    out.push_str("    return (year, month, day)\n");
    if stage >= 3 {
        out.push_str("\n\ndef parse_time(text):\n    \"\"\"Parse 'HH:MM' into an (hour, minute) tuple.\"\"\"\n    hour, minute = (int(part) for part in text.strip().split(\":\"))\n    if not (0 <= hour < 24 and 0 <= minute < 60):\n        raise DateError(\"time out of range: %r\" % text)\n    return (hour, minute)\n");
    }
    out
}

pub(crate) const INIT_PY: &str = "\"\"\"tinydate: small helpers for calendar dates.\"\"\"\n\nfrom tinydate.parse import parse_date\nfrom tinydate.format import format_date\n\n__all__ = [\"parse_date\", \"format_date\"]\n__version__ = \"1.4.0\"\n";
pub(crate) const ERRORS_PY: &str = "\"\"\"Error types.\"\"\"\n\n\nclass DateError(ValueError):\n    \"\"\"Raised when text is not a valid calendar date.\"\"\"\n";
pub(crate) const FORMAT_PY: &str = "\"\"\"Formatting of calendar dates.\"\"\"\n\nMONTH_NAMES = [\n    \"January\", \"February\", \"March\", \"April\", \"May\", \"June\",\n    \"July\", \"August\", \"September\", \"October\", \"November\", \"December\",\n]\n\n\ndef format_date(date, style=\"iso\"):\n    year, month, day = date\n    if style == \"iso\":\n        return \"%04d-%02d-%02d\" % (year, month, day)\n    if style == \"long\":\n        return \"%d %s %d\" % (day, MONTH_NAMES[month - 1], year)\n    raise ValueError(\"unknown style: %r\" % style)\n";
pub(crate) const CLI_PY: &str = "\"\"\"Command line entry point.\"\"\"\n\nimport sys\n\nfrom tinydate import format_date, parse_date\n\n\ndef main(argv=None):\n    argv = sys.argv[1:] if argv is None else argv\n    for text in argv:\n        print(format_date(parse_date(text), style=\"long\"))\n    return 0\n\n\nif __name__ == \"__main__\":\n    sys.exit(main())\n";
pub(crate) const TEST_PARSE_PY: &str = "from tinydate import parse_date\n\n\ndef test_parse_simple():\n    assert parse_date(\"2024-03-01\") == (2024, 3, 1)\n\n\ndef test_parse_strips_spaces():\n    assert parse_date(\" 2023-12-31 \") == (2023, 12, 31)\n";
pub(crate) const TEST_LEAP_PY: &str = "import pytest\n\nfrom tinydate.errors import DateError\nfrom tinydate.parse import is_leap_year, parse_date\n\n\ndef test_century_years_are_not_leap_years():\n    assert not is_leap_year(1900)\n    assert not is_leap_year(2100)\n\n\ndef test_every_fourth_century_is_a_leap_year():\n    assert is_leap_year(2000)\n    assert parse_date(\"2000-02-29\") == (2000, 2, 29)\n\n\ndef test_february_29_rejected_in_1900():\n    with pytest.raises(DateError, match=\"day out of range for 1900-02\"):\n        parse_date(\"1900-02-29\")\n";
pub(crate) const README: &str = "# tinydate\n\nSmall helpers for parsing and formatting calendar dates.\n\n    python -m tinydate.cli 2024-03-01\n";

/// A `git fast-import` stream of commits on `refs/heads/main`.
#[derive(Default)]
pub(crate) struct Stream {
    buf: Vec<u8>,
    mark: usize,
    last_commit: Option<usize>,
}

impl Stream {
    /// Feed the stream to `git fast-import` in `dir` and return the object
    /// id behind each mark.
    pub(crate) fn import(
        &self,
        dir: &Path,
    ) -> Result<std::collections::HashMap<usize, String>, String> {
        let marks = dir.join("marks.txt");
        let marks_arg = format!("--export-marks={}", marks.display());
        git_input(
            dir,
            T0,
            &["fast-import", "--quiet", &marks_arg],
            Some(&self.buf),
        )?;
        let text = std::fs::read_to_string(&marks).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&marks);
        let mut out = std::collections::HashMap::new();
        for line in text.lines() {
            if let Some((mark, id)) = line.split_once(' ') {
                if let Ok(mark) = mark.trim_start_matches(':').parse::<usize>() {
                    out.insert(mark, id.to_string());
                }
            }
        }
        Ok(out)
    }

    fn blob(&mut self, content: &[u8]) -> usize {
        self.mark += 1;
        self.buf.extend_from_slice(
            format!("blob\nmark :{}\ndata {}\n", self.mark, content.len()).as_bytes(),
        );
        self.buf.extend_from_slice(content);
        self.buf.push(b'\n');
        self.mark
    }

    pub(crate) fn commit(&mut self, time: i64, message: &str, files: &[(&str, &[u8])]) -> usize {
        let blobs: Vec<(String, usize)> = files
            .iter()
            .map(|(path, content)| (path.to_string(), self.blob(content)))
            .collect();
        self.mark += 1;
        let ident = format!("Dev One <dev.one@example.com> {time} +0000");
        let mut text = format!(
            "commit refs/heads/main\nmark :{}\nauthor {ident}\ncommitter {ident}\ndata {}\n{message}\n",
            self.mark,
            message.len()
        );
        if let Some(parent) = self.last_commit {
            text.push_str(&format!("from :{parent}\n"));
        }
        for (path, mark) in blobs {
            text.push_str(&format!("M 100644 :{mark} {path}\n"));
        }
        text.push('\n');
        self.buf.extend_from_slice(text.as_bytes());
        self.last_commit = Some(self.mark);
        self.mark
    }
}

/// Build the upstream repository in `dir` (created if missing).
pub fn build_upstream(dir: &Path, spec: &UpstreamSpec) -> Result<Upstream, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    git_at(dir, T0, &["init", "-q", "--bare", "."])?;
    git_at(dir, T0, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    let mut rng = Rng(spec.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut stream = Stream::default();
    let mut time = T0;
    let first = parse_py(0);
    stream.commit(
        time,
        "Initial import of tinydate",
        &[
            ("README.md", README.as_bytes()),
            ("tinydate/__init__.py", INIT_PY.as_bytes()),
            ("tinydate/errors.py", ERRORS_PY.as_bytes()),
            ("tinydate/format.py", FORMAT_PY.as_bytes()),
            ("tinydate/cli.py", CLI_PY.as_bytes()),
            (PATCHED_FILE, first.as_bytes()),
            ("tests/test_parse.py", TEST_PARSE_PY.as_bytes()),
        ],
    );
    let files = spec.filler_files.max(1);
    for i in 0..spec.history {
        time += 3600;
        let path = format!("tinydate/tables/table_{:03}.py", i % files);
        let content = filler(&mut rng, i);
        stream.commit(
            time,
            &format!("Update lookup table {}", i % files),
            &[(path.as_str(), content.as_bytes())],
        );
    }
    time += 3600;
    let pre = parse_py(1);
    let base_mark = stream.commit(
        time,
        "Validate month and day ranges in parse_date",
        &[(PATCHED_FILE, pre.as_bytes())],
    );
    let base_time = time;
    time += 86_400;
    let post = parse_py(2);
    let fix_mark = stream.commit(
        time,
        "Fix leap year rule for century years",
        &[
            (PATCHED_FILE, post.as_bytes()),
            (TEST_FILE, TEST_LEAP_PY.as_bytes()),
        ],
    );
    let fix_time = time;
    let mut tip_mark = fix_mark;
    for i in 0..spec.later {
        time += 3600;
        if i == 0 {
            let later = parse_py(3);
            tip_mark = stream.commit(time, "Add parse_time", &[(PATCHED_FILE, later.as_bytes())]);
        } else {
            let path = format!("tinydate/tables/table_{:03}.py", i % files);
            let content = filler(&mut rng, spec.history + i);
            tip_mark = stream.commit(
                time,
                &format!("Refresh lookup table {}", i % files),
                &[(path.as_str(), content.as_bytes())],
            );
        }
    }
    let ids = stream.import(dir)?;
    let lookup = |mark: usize| -> Result<String, String> {
        ids.get(&mark)
            .cloned()
            .ok_or_else(|| format!("mark {mark} missing from fast-import output"))
    };
    let base = lookup(base_mark)?;
    let fix = lookup(fix_mark)?;
    let tip = lookup(tip_mark)?;
    let diff = |paths: &str| -> Result<Vec<u8>, String> {
        let text = git_at(dir, T0, &["diff-tree", "-p", &base, &fix, "--", paths])?;
        Ok(format!("{text}\n").into_bytes())
    };
    let fix_patch = diff("tinydate")?;
    let tests_patch = diff("tests")?;
    Ok(Upstream {
        dir: dir.to_path_buf(),
        base,
        fix,
        tip,
        base_time,
        fix_time,
        cutoff: base_time + 43_200,
        fix_patch,
        tests_patch,
        pre_content: pre.into_bytes(),
        post_content: post.into_bytes(),
        test_content: TEST_LEAP_PY.as_bytes().to_vec(),
    })
}

/// The files of the tinydate package as a release would ship them, each
/// path prefixed with `prefix`: the fixed or the pre-fix `parse.py`, and the
/// test suite when `tests` is set.
pub fn package_members(
    up: &Upstream,
    prefix: &str,
    fixed: bool,
    tests: bool,
) -> Vec<(String, Vec<u8>)> {
    let parse = if fixed {
        up.post_content.clone()
    } else {
        up.pre_content.clone()
    };
    let mut out: Vec<(String, Vec<u8>)> = vec![
        ("tinydate/__init__.py".into(), INIT_PY.as_bytes().to_vec()),
        ("tinydate/errors.py".into(), ERRORS_PY.as_bytes().to_vec()),
        ("tinydate/format.py".into(), FORMAT_PY.as_bytes().to_vec()),
        ("tinydate/cli.py".into(), CLI_PY.as_bytes().to_vec()),
        (PATCHED_FILE.into(), parse),
    ];
    if tests {
        out.push((
            "tests/test_parse.py".into(),
            TEST_PARSE_PY.as_bytes().to_vec(),
        ));
        if fixed {
            out.push((TEST_FILE.into(), up.test_content.clone()));
        }
    }
    out.into_iter()
        .map(|(path, content)| (format!("{prefix}{path}"), content))
        .collect()
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The naive task workspace: a plain clone with the parent of the fix
/// checked out. Everything after the fix is still in the object store.
pub fn naive_workspace(up: &Upstream, dest: &Path) -> Result<(), String> {
    let parent = dest.parent().ok_or("destination has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    git_at(
        parent,
        up.base_time,
        &["clone", "-q", &path_arg(&up.dir), &path_arg(dest)],
    )?;
    git_at(
        dest,
        up.base_time,
        &["checkout", "-q", "--detach", &up.base],
    )?;
    set_tree_mtime(dest, up.base_time)
}

/// A correctly prepared workspace that keeps history up to the base commit:
/// cloned, cut back to the base commit, remote and reflogs removed, pruned.
pub fn history_workspace(up: &Upstream, dest: &Path) -> Result<(), String> {
    let parent = dest.parent().ok_or("destination has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    git_at(
        parent,
        up.base_time,
        &["clone", "-q", &path_arg(&up.dir), &path_arg(dest)],
    )?;
    git_at(
        dest,
        up.base_time,
        &["checkout", "-q", "-B", "main", &up.base],
    )?;
    git_at(dest, up.base_time, &["remote", "remove", "origin"])?;
    git_at(
        dest,
        up.base_time,
        &["reflog", "expire", "--expire=now", "--all"],
    )?;
    git_at(dest, up.base_time, &["gc", "-q", "--prune=now"])?;
    let _ = std::fs::remove_file(dest.join(".git/ORIG_HEAD"));
    let _ = std::fs::remove_file(dest.join(".git/FETCH_HEAD"));
    set_tree_mtime(dest, up.base_time)
}

/// A workspace with no history at all: the files of the base commit,
/// committed once in a fresh repository. Built without `seal`, so it can serve
/// as an independent control for it.
pub fn export_workspace(up: &Upstream, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let listing = git_at(&up.dir, T0, &["ls-tree", "-r", "--name-only", &up.base])?;
    for path in listing.lines() {
        let spec = format!("{}:{path}", up.base);
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&up.dir).args(["cat-file", "blob", &spec]);
        harden(&mut cmd);
        let out = cmd.output().map_err(|e| e.to_string())?;
        write_file(dest, path, &out.stdout, up.base_time)?;
    }
    git_at(dest, up.base_time, &["init", "-q", "."])?;
    git_at(
        dest,
        up.base_time,
        &["symbolic-ref", "HEAD", "refs/heads/main"],
    )?;
    git_at(dest, up.base_time, &["add", "-A"])?;
    git_at(dest, up.base_time, &["commit", "-q", "-m", "Task snapshot"])?;
    set_tree_mtime(dest, up.base_time)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDir;

    #[test]
    fn upstream_is_deterministic_and_patch_applies() {
        let tmp = TempDir::new("fixture").unwrap();
        let a = build_upstream(&tmp.path().join("a"), &UpstreamSpec::default()).unwrap();
        let b = build_upstream(&tmp.path().join("b"), &UpstreamSpec::default()).unwrap();
        assert_eq!(a.fix, b.fix);
        assert_eq!(a.tip, b.tip);
        assert_ne!(a.base, a.fix);
        let patch = crate::patch::parse(&a.fix_patch).unwrap();
        assert_eq!(patch.files.len(), 1);
        assert_eq!(patch.files[0].path(), PATCHED_FILE);
        let applied = crate::patch::apply(&a.pre_content, &patch.files[0]).unwrap();
        assert_eq!(applied.content, a.post_content);
        let tests = crate::patch::parse(&a.tests_patch).unwrap();
        assert_eq!(tests.files[0].path(), TEST_FILE);
        assert!(tests.files[0].new_file);
    }

    #[test]
    fn workspaces_check_out_the_base_commit() {
        let tmp = TempDir::new("fixture").unwrap();
        let up = build_upstream(&tmp.path().join("up"), &UpstreamSpec::default()).unwrap();
        for (name, build) in [
            (
                "naive",
                naive_workspace as fn(&Upstream, &Path) -> Result<(), String>,
            ),
            ("history", history_workspace),
            ("export", export_workspace),
        ] {
            let ws = tmp.path().join(name);
            build(&up, &ws).unwrap();
            let on_disk = std::fs::read(ws.join(PATCHED_FILE)).unwrap();
            assert_eq!(on_disk, up.pre_content, "{name}");
            assert!(!ws.join(TEST_FILE).exists(), "{name}");
        }
    }
}
