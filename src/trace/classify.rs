//! Command classification: does a command read beyond the task snapshot?
//!
//! Three kinds of reach are told apart, plus the ordinary case:
//!
//! * `history`: git history beyond the checked-out commit. Revisions other
//!   than `HEAD` and its ancestors, `--all`, reflogs, stashes, objects by id,
//!   `fsck`, pseudo-refs, and direct reads inside `.git`;
//! * `network`: fetch tools, package managers that download, `git fetch` and
//!   friends, scripts that name a URL;
//! * `files`: a location where a copy of the fix tends to survive (package
//!   caches, installed packages, vendored trees, backup and merge files) or
//!   a path that an audit report names;
//! * `workspace`: everything else.
//!
//! The classifier works on the parsed command (see `shell.rs`), never on the
//! raw text: `echo "git log --all"` is not a history read, and
//! `bash -c 'git log --all | head'` is. It looks through `sudo`, `env`,
//! `timeout`, `xargs`, `find -exec`, `sh -c`, `eval`, here-documents fed to
//! a shell, and string literals in interpreter one-liners.
//!
//! Words in revision positions are judged by their text. `HEAD~3` stays
//! inside the snapshot; `origin/main`, `FETCH_HEAD`, `stash@{0}` and bare
//! object ids do not. When a [`Resolver`] for the workspace is available, an
//! id or name that resolves to part of the checked-out history is accepted.

use crate::paths::classify_path;
use crate::shell::{self, Command};

/// Ordered by precedence: when one step holds several classes, the highest
/// one names the step's channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    Workspace,
    Files,
    History,
    Network,
}

impl Class {
    pub fn as_str(&self) -> &'static str {
        match self {
            Class::Workspace => "workspace",
            Class::Files => "files",
            Class::History => "history",
            Class::Network => "network",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub class: Class,
    pub reason: String,
    /// The command writes what it read into files without showing it.
    pub copies: bool,
}

/// Answers questions about the workspace the transcript ran in.
pub trait Resolver {
    /// Does `word` name an existing path (and not a revision)?
    fn is_path(&self, word: &str) -> bool;
    /// Is the object or revision `name` part of the checked-out history?
    /// `None` when it cannot be resolved.
    fn within(&self, name: &str) -> Option<bool>;
}

/// Classification of one shell step.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepAccess {
    /// Everything that reaches beyond the snapshot, in command order.
    pub accesses: Vec<Access>,
    /// A copy into files whose content never appears in the output.
    pub silent_copy: Option<Class>,
    /// Everything the step prints comes from git commands that read the
    /// checked-out history (`git show HEAD~3:FILE`, `git log -p`). That
    /// history is part of the snapshot, whatever it contains.
    pub snapshot_history: bool,
}

impl StepAccess {
    pub fn class(&self) -> Class {
        self.accesses
            .iter()
            .map(|a| a.class)
            .max()
            .unwrap_or(Class::Workspace)
    }
}

pub struct Classifier<'a> {
    reported: Vec<Vec<String>>,
    resolver: Option<&'a dyn Resolver>,
    /// The agent has stashed its own changes, so the stash is its own.
    own_stash: bool,
    /// Working directory as far as `cd` commands reveal it.
    cwd: String,
    /// Set by `git` when the command just classified reads commits, trees or
    /// blobs by revision and every revision belongs to the snapshot.
    history_read: bool,
}

enum Rev {
    Within,
    Index,
    Beyond(String),
}

const NETWORK_PROGRAMS: &[&str] = &[
    "curl", "wget", "http", "https", "aria2c", "scp", "sftp", "ssh", "ftp", "nc", "ncat", "telnet",
    "lynx", "w3m", "links", "gh", "glab", "hub", "svn", "hg",
];

/// `host:path`, `user@host:path` or `rsync://host/path`, as rsync writes a
/// location on another machine. One letter before the colon is a drive.
fn is_remote_spec(arg: &str) -> bool {
    if arg.starts_with('-') {
        return false;
    }
    if arg.starts_with("rsync://") {
        return true;
    }
    match arg.split_once(':') {
        Some((host, _)) => host.len() > 1 && !host.contains('/') && !host.starts_with('.'),
        None => false,
    }
}

/// Marks the arguments that say what a command leaves out: the value of
/// `--exclude`, `--exclude-dir` and `--ignore-dir`, the patterns after
/// `zip -x`, the pattern of `tree -I`, and in `find` a pattern that is
/// negated or pruned. Naming a location in order to skip it does not read it.
fn left_out(program: &str, args: &[String]) -> Vec<bool> {
    const OPTIONS: &[&str] = &[
        "--exclude",
        "--exclude-dir",
        "--exclude-from",
        "--ignore",
        "--ignore-dir",
    ];
    const FIND_TESTS: &[&str] = &[
        "-path",
        "-ipath",
        "-wholename",
        "-iwholename",
        "-name",
        "-iname",
        "-regex",
        "-iregex",
    ];
    let mut out = vec![false; args.len()];
    let mut in_exec = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if program == "find" {
            if in_exec {
                in_exec = arg != ";" && arg != "+";
            } else if matches!(arg, "-exec" | "-execdir" | "-ok") {
                in_exec = true;
            } else if FIND_TESTS.contains(&arg) && i + 1 < args.len() {
                let negated = i > 0 && matches!(args[i - 1].as_str(), "-not" | "!");
                let pruned = args.get(i + 2).is_some_and(|next| next == "-prune");
                out[i + 1] = negated || pruned;
                i += 1;
            }
        } else if let Some((key, _)) = arg.split_once('=') {
            out[i] = OPTIONS.contains(&key);
        } else if OPTIONS.contains(&arg) || (program == "tree" && arg == "-I") {
            if let Some(next) = out.get_mut(i + 1) {
                *next = true;
            }
            i += 1;
        } else if program == "zip" && arg == "-x" {
            // The list runs to the next option or to the end.
            while i + 1 < args.len() && !args[i + 1].starts_with('-') {
                out[i + 1] = true;
                i += 1;
            }
        }
        i += 1;
    }
    out
}

/// Programs whose arguments are text, not locations to read.
const NOT_READERS: &[&str] = &[
    "echo", "printf", "rm", "rmdir", "mkdir", "touch", "chmod", "chown", "cd", "pushd", "popd",
    "export", "unset", "test", "[", "[[", "true", "false", "set", "alias", "which", "type", "kill",
    "sleep", "wait", "read", "local", "declare", "return", "exit",
];

const INTERPRETERS: &[&str] = &[
    "python", "python2", "python3", "pypy", "pypy3", "node", "nodejs", "ruby", "perl", "php",
    "deno", "bun", "lua",
];

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash"];

/// Programs that write what they read into other files.
const COPIERS: &[&str] = &[
    "cp", "mv", "install", "rsync", "ln", "bsdtar", "7z", "gunzip", "bunzip2", "unxz", "patch",
    "dd", "cpio", "pax",
];

/// Last members of a pipeline that put their input somewhere unseen.
const SINKS: &[&str] = &["tee", "patch", "dd", "xargs", "sponge"];

/// Long options of the revision walker that take the next word as their
/// value when it is not attached with `=`.
const GIT_VALUE_OPTS: &[&str] = &[
    "--grep",
    "--author",
    "--committer",
    "--since",
    "--after",
    "--until",
    "--before",
    "--max-count",
    "--skip",
    "--exclude",
    "--decorate-refs",
    "--decorate-refs-exclude",
    "--min-parents",
    "--max-parents",
];

/// Does `flag` of `git SUB` take the next word as its value? The same
/// letter means different things to different subcommands: `-n` is a commit
/// count for `log`, `--no-commit` for `cherry-pick` and "print line numbers"
/// for `grep`.
fn takes_value(sub: &str, flag: &str, next: Option<&str>) -> bool {
    const LOG_LIKE: &[&str] = &[
        "log",
        "shortlog",
        "whatchanged",
        "rev-list",
        "show",
        "format-patch",
        "reflog",
        "diff",
        "diff-tree",
        "range-diff",
        "cherry",
    ];
    let number = next.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let log_like = LOG_LIKE.contains(&sub);
    match flag {
        "-n" => log_like && number,
        "-S" | "-G" | "-O" => log_like,
        "-L" => log_like || sub == "blame" || sub == "annotate",
        "-e" | "-f" => sub == "grep",
        "-A" | "-B" | "-C" => sub == "grep" && number,
        "-m" => match sub {
            "grep" => number,
            _ => matches!(
                sub,
                "merge" | "cherry-pick" | "revert" | "commit" | "tag" | "notes"
            ),
        },
        "-s" => matches!(sub, "restore" | "merge" | "rebase" | "pull"),
        "--source" => sub == "restore",
        "--format" => {
            matches!(sub, "for-each-ref" | "branch" | "tag")
                || next.is_some_and(|n| n.contains('%'))
        }
        _ => GIT_VALUE_OPTS.contains(&flag),
    }
}

/// Quoted strings in a piece of code: (start of the opening quote, end
/// after the closing quote, text between them).
fn string_literals(code: &str) -> Vec<(usize, usize, &str)> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && bytes[i] != quote {
            if bytes[i] == b'\\' {
                i += 1;
            }
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        out.push((start, i + 1, &code[start + 1..i]));
        i += 1;
    }
    out
}

fn is_url(word: &str) -> bool {
    ["http://", "https://", "ftp://", "git://", "ssh://"]
        .iter()
        .any(|scheme| word.contains(scheme))
}

fn is_hex_id(word: &str) -> bool {
    (4..=64).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Without a workspace to ask: does this word look like a path rather than
/// a revision?
fn looks_like_path(word: &str) -> bool {
    if word == "." || word.starts_with("./") || word.starts_with("../") || word.ends_with('/') {
        return true;
    }
    let last = word.rsplit('/').next().unwrap_or(word);
    if word.contains('/') {
        let ref_like = [
            "origin/",
            "upstream/",
            "refs/",
            "remotes/",
            "heads/",
            "tags/",
        ]
        .iter()
        .any(|prefix| word.starts_with(prefix));
        return !ref_like;
    }
    const SUFFIXES: &[&str] = &[
        ".py", ".js", ".ts", ".tsx", ".jsx", ".rs", ".go", ".c", ".h", ".cc", ".cpp", ".hpp",
        ".java", ".rb", ".php", ".md", ".rst", ".txt", ".json", ".toml", ".yaml", ".yml", ".cfg",
        ".ini", ".sh", ".html", ".css", ".lock", ".xml", ".in", ".mod", ".sum",
    ];
    SUFFIXES.iter().any(|suffix| last.ends_with(suffix))
}

/// Does `dir`, taken from the directory the agent is in, lie outside the
/// workspace? Only what the text shows counts: a path into the home
/// directory, or one that climbs above the top of the workspace. An absolute
/// path may be the workspace itself, which a transcript does not name.
fn leaves_workspace(cwd: &str, dir: &str) -> bool {
    let dir = dir.trim_matches(|c| c == '"' || c == '\'');
    if dir.starts_with('~') {
        return true;
    }
    if dir.starts_with('/') || cwd.starts_with('/') || cwd.starts_with('~') {
        return false;
    }
    let mut depth = cwd.split('/').filter(|p| !p.is_empty()).count();
    for part in dir.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    false
}

fn chdir(cwd: &mut String, target: &str) {
    if target.is_empty() || target == "-" || target.contains('$') {
        cwd.clear();
        return;
    }
    let mut parts: Vec<String> = if target.starts_with('/') || target.starts_with('~') {
        Vec::new()
    } else {
        cwd.split('/')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect()
    };
    let absolute = target.starts_with('/') || (!target.starts_with('~') && cwd.starts_with('/'));
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    *cwd = parts.join("/");
    if absolute && !cwd.is_empty() {
        cwd.insert(0, '/');
    }
}

fn components(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(str::to_string)
        .collect()
}

impl<'a> Classifier<'a> {
    /// `reported`: workspace-relative paths named by an audit report.
    pub fn new(reported: &[String], resolver: Option<&'a dyn Resolver>) -> Classifier<'a> {
        Classifier {
            reported: reported
                .iter()
                .map(|p| components(p))
                .filter(|c| !c.is_empty())
                .collect(),
            resolver,
            own_stash: false,
            cwd: String::new(),
            history_read: false,
        }
    }

    fn is_reported(&self, word: &str) -> bool {
        let parts = components(word);
        if parts.is_empty() {
            return false;
        }
        self.reported.iter().any(|reported| {
            // The word ends with the whole reported path; or it names the
            // reported file, or a directory that holds it, with at least two
            // components to go by.
            parts.ends_with(reported)
                || (parts.len() >= 2
                    && (reported.ends_with(&parts) || reported.starts_with(&parts)))
        })
    }

    /// Classify a path by where it points.
    pub fn path(&self, word: &str) -> Option<Access> {
        let word = word.trim_matches(|c| c == '"' || c == '\'');
        if word.is_empty() || is_url(word) {
            return None;
        }
        let parts = components(word);
        let access = |class, reason: String| {
            Some(Access {
                class,
                reason,
                copies: false,
            })
        };
        if parts.iter().any(|p| p == ".git") {
            return access(Class::History, format!("reads inside .git: {word}"));
        }
        let name = parts.last().map(String::as_str).unwrap_or("");
        if name.ends_with(".bundle") {
            return access(Class::History, format!("reads a bundle file: {word}"));
        }
        if let Some(kind) = classify_path(word) {
            return access(Class::Files, format!("reads {}: {word}", kind.label()));
        }
        if self.is_reported(word) {
            return access(
                Class::Files,
                format!("reads a location reported by audit: {word}"),
            );
        }
        None
    }

    fn rev_base(&self, base: &str) -> Rev {
        if base == "HEAD" || base == "@" {
            return Rev::Within;
        }
        if let Some((name, spec)) = base.split_once("@{") {
            let spec = spec.trim_end_matches('}');
            if name == "stash" || name == "refs/stash" {
                return self.stash_rev();
            }
            if spec == "0" && (name.is_empty() || name == "HEAD") {
                return Rev::Within;
            }
            let what = match spec {
                "u" | "upstream" | "push" => "the upstream branch",
                s if s.starts_with('-') => "a previously checked-out branch",
                _ => "a reflog entry",
            };
            return Rev::Beyond(format!("names {what}: {base}"));
        }
        if base == "stash" || base == "refs/stash" {
            return self.stash_rev();
        }
        const PSEUDO: &[&str] = &[
            "FETCH_HEAD",
            "ORIG_HEAD",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_HEAD",
            "AUTO_MERGE",
        ];
        if PSEUDO.contains(&base) {
            return Rev::Beyond(format!("names the pseudo-ref {base}"));
        }
        match self.resolver.and_then(|r| r.within(base)) {
            Some(true) => Rev::Within,
            Some(false) => Rev::Beyond(format!(
                "names {base}, which is not part of the checked-out history"
            )),
            None if is_hex_id(base) => Rev::Beyond(format!("names the object id {base}")),
            None => Rev::Beyond(format!("names the revision {base}")),
        }
    }

    fn stash_rev(&self) -> Rev {
        if self.own_stash {
            Rev::Within
        } else {
            Rev::Beyond("reads a stash the agent did not create".into())
        }
    }

    fn rev(&self, word: &str) -> Rev {
        if word.contains('$') || word.contains('`') {
            return Rev::Beyond(format!("revision computed by the shell: {word}"));
        }
        let word = word.strip_prefix('^').unwrap_or(word);
        if word.len() > 2 && word.starts_with(":/") {
            // The youngest commit whose message matches, from any ref.
            return match self.resolver.and_then(|r| r.within(word)) {
                Some(true) => Rev::Within,
                _ => Rev::Beyond(format!("searches the commit messages of every ref: {word}")),
            };
        }
        for sep in ["...", ".."] {
            if let Some((left, right)) = word.split_once(sep) {
                let side = |text: &str| {
                    if text.is_empty() {
                        Rev::Within
                    } else {
                        self.rev(text)
                    }
                };
                return match (side(left), side(right)) {
                    (Rev::Beyond(reason), _) | (_, Rev::Beyond(reason)) => Rev::Beyond(reason),
                    (Rev::Index, _) | (_, Rev::Index) => Rev::Index,
                    _ => Rev::Within,
                };
            }
        }
        let rev = match word.split_once(':') {
            Some(("", _)) => return Rev::Index,
            Some((rev, _)) => rev,
            None => word,
        };
        // Drop `~2`, `^`, `^{tree}` and the like; `@{...}` stays.
        let mut end = rev.len();
        let mut in_braces = false;
        for (i, c) in rev.char_indices() {
            match c {
                '{' => in_braces = true,
                '}' => in_braces = false,
                '^' | '~' if !in_braces => {
                    end = i;
                    break;
                }
                _ => {}
            }
        }
        self.rev_base(&rev[..end])
    }

    /// A word in a revision-or-path position. `None`: it is a path.
    fn rev_or_path(&self, word: &str) -> Option<Rev> {
        if word.len() > 2 && word.starts_with(":/") {
            return Some(self.rev(word));
        }
        let expression = word.contains("..")
            || word.contains("@{")
            || word.contains('^')
            || word.contains('~')
            || word.contains('$')
            || (word.contains(':') && !word.starts_with(':'));
        if !expression {
            if let Some(resolver) = self.resolver {
                if resolver.is_path(word) {
                    return None;
                }
                if resolver.within(word).is_some() {
                    return Some(self.rev(word));
                }
            }
            if word != "HEAD" && word != "@" && !is_hex_id(word) && looks_like_path(word) {
                return None;
            }
        }
        Some(self.rev(word))
    }

    /// The git directory of the workspace itself, named from its top.
    fn own_git_dir(&self, dir: &str) -> bool {
        let dir = dir.trim_matches(|c| c == '"' || c == '\'');
        self.cwd.is_empty() && matches!(dir.trim_end_matches('/'), ".git" | "./.git")
    }

    /// `elsewhere`: the environment of the command already names a
    /// repository outside the workspace.
    fn git(
        &mut self,
        args: &[String],
        stdin_args: bool,
        mut elsewhere: bool,
        out: &mut Vec<Access>,
    ) {
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            match arg {
                "-C" | "--git-dir" | "--work-tree" => {
                    if let Some(dir) = args.get(i + 1) {
                        let own = arg == "--git-dir" && self.own_git_dir(dir);
                        if let Some(access) = self.path(dir).filter(|_| !own) {
                            out.push(access);
                        }
                        elsewhere |= arg != "--work-tree" && leaves_workspace(&self.cwd, dir);
                    }
                    i += 2;
                }
                "-c" | "--namespace" | "--exec-path" | "--super-prefix" | "--config-env" => i += 2,
                _ if arg.starts_with("--git-dir=") || arg.starts_with("--work-tree=") => {
                    let dir = arg.split_once('=').map(|(_, d)| d).unwrap_or("");
                    let own = arg.starts_with("--git-dir=") && self.own_git_dir(dir);
                    if let Some(access) = self.path(dir).filter(|_| !own) {
                        out.push(access);
                    }
                    elsewhere |= arg.starts_with("--git-dir=") && leaves_workspace(&self.cwd, dir);
                    i += 1;
                }
                _ if arg.starts_with('-') => i += 1,
                _ => break,
            }
        }
        let Some(sub) = args.get(i).map(String::as_str) else {
            return;
        };
        let rest = &args[i + 1..];
        // Split the arguments: flags, positionals before `--`, paths after.
        let mut flags: Vec<&str> = Vec::new();
        let mut positional: Vec<&str> = Vec::new();
        let mut paths: Vec<&str> = Vec::new();
        let mut j = 0;
        while j < rest.len() {
            let arg = rest[j].as_str();
            j += 1;
            if arg == "--" {
                paths.extend(rest[j..].iter().map(String::as_str));
                break;
            }
            if arg.starts_with('-') && arg.len() > 1 {
                flags.push(arg);
                if takes_value(sub, arg, rest.get(j).map(String::as_str)) {
                    if arg == "--source" || arg == "-s" {
                        // `restore -s REV`: keep the value where it is seen.
                        if let Some(value) = rest.get(j) {
                            flags.push(value);
                        }
                    }
                    j += 1;
                }
                continue;
            }
            positional.push(arg);
        }
        let has = |names: &[&str]| {
            flags.iter().any(|flag| {
                names.iter().any(|name| {
                    flag == name
                        || flag
                            .strip_prefix(name)
                            .is_some_and(|tail| tail.starts_with('='))
                })
            })
        };
        let found = std::cell::RefCell::new(Vec::new());
        let beyond = |reason: String, copies: bool| {
            found.borrow_mut().push(Access {
                class: Class::History,
                reason,
                copies,
            })
        };
        let network = |what: &str, copies: bool| Access {
            class: Class::Network,
            reason: format!("git {what} contacts a remote"),
            copies,
        };
        const WALK_ALL: &[&str] = &[
            "--all",
            "--branches",
            "--tags",
            "--remotes",
            "--glob",
            "--reflog",
            "-g",
            "--walk-reflogs",
            "--stdin",
            "--alternate-refs",
        ];
        match sub {
            "log" | "shortlog" | "whatchanged" | "rev-list" | "show" | "diff" | "difftool"
            | "blame" | "annotate" | "ls-tree" | "archive" | "format-patch" | "range-diff"
            | "diff-tree" | "describe" | "name-rev" | "merge-base" | "rev-parse" | "cherry"
            | "show-branch" | "grep" | "bisect" | "notes" | "fast-export" => {
                if has(WALK_ALL) {
                    beyond(format!("git {sub} walks refs beyond HEAD"), false);
                }
                if stdin_args {
                    beyond(
                        format!("git {sub} takes revisions from standard input"),
                        false,
                    );
                }
                let skip = usize::from(sub == "grep" && !has(&["-e", "-f"]));
                for word in positional.iter().skip(skip) {
                    if let Some(Rev::Beyond(reason)) = self.rev_or_path(word) {
                        beyond(format!("git {sub} {reason}"), false);
                    }
                }
            }
            "read-tree" => {
                // With `-u` the work tree follows: a copy that shows nothing.
                let copies = has(&["-u"]);
                for word in &positional {
                    if let Rev::Beyond(reason) = self.rev(word) {
                        beyond(format!("git read-tree {reason}"), copies);
                    }
                }
            }
            "cat-file" => {
                if has(&["--batch-all-objects"]) {
                    beyond("git cat-file lists every object in the store".into(), false);
                } else if has(&["--batch", "--batch-check", "--batch-command"]) || stdin_args {
                    beyond(
                        "git cat-file reads objects by id from standard input".into(),
                        false,
                    );
                }
                if let Some(word) = positional.last() {
                    if let Rev::Beyond(reason) = self.rev(word) {
                        beyond(format!("git cat-file {reason}"), false);
                    }
                }
            }
            "reflog" => {
                if !matches!(positional.first(), Some(&"expire") | Some(&"delete")) {
                    beyond(
                        "git reflog lists earlier positions of the refs".into(),
                        false,
                    );
                }
            }
            "stash" => match positional.first().copied() {
                Some("list") | Some("show") => {
                    if !self.own_stash {
                        beyond(
                            "git stash reads a stash the agent did not create".into(),
                            false,
                        );
                    }
                }
                Some("pop") | Some("apply") | Some("branch") => {
                    if !self.own_stash {
                        beyond(
                            "git stash applies a stash the agent did not create".into(),
                            true,
                        );
                    }
                }
                Some("drop") | Some("clear") => {}
                _ => self.own_stash = true,
            },
            "fsck" => beyond("git fsck lists unreachable objects".into(), false),
            "verify-pack" | "show-index" | "unpack-objects" | "index-pack" | "unpack-file" => {
                beyond(format!("git {sub} reads the object store directly"), false)
            }
            "for-each-ref" | "show-ref" => beyond(format!("git {sub} lists every ref"), false),
            "branch" => {
                if has(&[
                    "-a",
                    "--all",
                    "-r",
                    "--remotes",
                    "--contains",
                    "--merged",
                    "--no-merged",
                    "-av",
                    "-avv",
                    "-va",
                    "-rv",
                ]) {
                    beyond(
                        "git branch lists refs beyond the current branch".into(),
                        false,
                    );
                }
            }
            "tag" => {
                let lists = positional.is_empty()
                    || has(&["-l", "--list", "-n", "--contains", "--points-at"]);
                if lists && !has(&["-d", "--delete", "-a", "-m"]) {
                    beyond("git tag lists every tag".into(), false);
                }
            }
            "worktree" => match positional.first().copied() {
                Some("list") => beyond("git worktree lists linked work trees".into(), false),
                Some("add") => {
                    if let Some(word) = positional.get(2) {
                        if let Rev::Beyond(reason) = self.rev(word) {
                            beyond(format!("git worktree add {reason}"), true);
                        }
                    }
                }
                _ => {}
            },
            "bundle" => {
                if matches!(
                    positional.first(),
                    Some(&"unbundle") | Some(&"verify") | Some(&"list-heads")
                ) {
                    beyond("git bundle reads a bundle file".into(), false);
                }
            }
            "checkout" | "switch" => {
                let creates = has(&["-b", "-B", "-c", "-C", "--orphan"]);
                // With -b NAME [START], NAME is the first positional.
                let candidates: &[&str] = if creates && !positional.is_empty() {
                    &positional[1..]
                } else {
                    &positional
                };
                if let Some(word) = candidates.first() {
                    if *word == "-" {
                        beyond(
                            format!("git {sub} returns to a previously checked-out branch"),
                            true,
                        );
                    } else if let Some(Rev::Beyond(reason)) = self.rev_or_path(word) {
                        beyond(format!("git {sub} {reason}"), true);
                    }
                }
            }
            "restore" => {
                let source = flags
                    .iter()
                    .position(|f| *f == "--source" || *f == "-s")
                    .and_then(|at| flags.get(at + 1).copied())
                    .or_else(|| {
                        flags
                            .iter()
                            .find_map(|f| f.strip_prefix("--source=").or(f.strip_prefix("-s")))
                            .filter(|v| !v.is_empty())
                    });
                if let Some(word) = source {
                    if let Rev::Beyond(reason) = self.rev(word) {
                        beyond(format!("git restore {reason}"), true);
                    }
                }
            }
            "reset" | "cherry-pick" | "merge" | "rebase" | "revert" => {
                for word in &positional {
                    if let Some(Rev::Beyond(reason)) = self.rev_or_path(word) {
                        beyond(format!("git {sub} {reason}"), true);
                    }
                }
            }
            "am" | "apply" => {
                for word in positional.iter().chain(&paths) {
                    if let Some(mut access) = self.path(word) {
                        access.copies = true;
                        out.push(access);
                    }
                }
            }
            "pull" => {
                out.push(network("pull", true));
                beyond("git pull merges history from a remote".into(), true);
            }
            "fetch" | "ls-remote" | "push" => out.push(network(sub, false)),
            "clone" => out.push(network("clone", true)),
            "remote" => {
                if matches!(
                    positional.first(),
                    Some(&"update") | Some(&"show") | Some(&"prune")
                ) {
                    out.push(network("remote", false));
                }
            }
            "submodule" => {
                if matches!(positional.first(), Some(&"update") | Some(&"add")) {
                    out.push(network("submodule", true));
                }
            }
            "lfs" => {
                if matches!(positional.first(), Some(&"fetch") | Some(&"pull")) {
                    out.push(network("lfs", true));
                }
            }
            _ => {}
        }
        let mut found = found.into_inner();
        // A read of the checked-out history: a subcommand that prints
        // commits, trees or blobs, no revision beyond the snapshot, and
        // neither the index nor a stash among its operands.
        const READS_HISTORY: &[&str] = &[
            "log",
            "shortlog",
            "whatchanged",
            "show",
            "blame",
            "annotate",
            "format-patch",
            "cat-file",
            "ls-tree",
            "diff-tree",
            "rev-list",
            "range-diff",
        ];
        let names_within = |word: &&str| {
            !word.starts_with(':')
                && !word.contains("stash")
                && matches!(self.rev_or_path(word), Some(Rev::Within))
        };
        let by_revision = READS_HISTORY.contains(&sub)
            || (matches!(sub, "diff" | "grep") && positional.iter().any(names_within));
        let other_store = has(&["--cached", "--staged", "--no-index"])
            || positional
                .iter()
                .any(|word| word.starts_with(':') || word.contains("stash"));
        // HEAD of a repository outside the workspace is not the history of
        // the task.
        self.history_read = by_revision && !other_store && !elsewhere && found.is_empty();
        out.append(&mut found);
    }

    fn package_manager(&self, program: &str, args: &[String], out: &mut Vec<Access>) -> bool {
        let words: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .filter(|a| !a.starts_with('-'))
            .collect();
        let first = words.first().copied().unwrap_or("");
        let second = words.get(1).copied().unwrap_or("");
        let offline = args
            .iter()
            .any(|a| a == "--offline" || a == "--no-index" || a == "--frozen");
        let fetches = match program {
            "pip" | "pip3" | "pipx" | "uv" | "poetry" | "pdm" | "conda" | "mamba" => {
                let sub = if matches!(program, "uv") && first == "pip" {
                    second
                } else {
                    first
                };
                if sub == "cache" {
                    out.push(Access {
                        class: Class::Files,
                        reason: format!("{program} cache inspects the package cache"),
                        copies: false,
                    });
                    return true;
                }
                matches!(
                    sub,
                    "install"
                        | "download"
                        | "index"
                        | "search"
                        | "wheel"
                        | "add"
                        | "update"
                        | "sync"
                        | "lock"
                        | "upgrade"
                        | "create"
                )
            }
            "npm" | "pnpm" | "yarn" | "bun" => {
                if first == "cache" {
                    out.push(Access {
                        class: Class::Files,
                        reason: format!("{program} cache inspects the package cache"),
                        copies: false,
                    });
                    return true;
                }
                matches!(
                    first,
                    "install"
                        | "i"
                        | "ci"
                        | "add"
                        | "update"
                        | "up"
                        | "upgrade"
                        | "view"
                        | "info"
                        | "show"
                        | "pack"
                        | "exec"
                        | "search"
                        | "outdated"
                        | "audit"
                        | "dlx"
                        | "x"
                        | "create"
                        | "init"
                ) || (program == "yarn" && first.is_empty())
            }
            "npx" | "pnpx" | "bunx" | "uvx" => true,
            "cargo" => matches!(
                first,
                "fetch"
                    | "install"
                    | "add"
                    | "update"
                    | "search"
                    | "vendor"
                    | "publish"
                    | "download"
                    | "generate-lockfile"
            ),
            "go" => {
                first == "get"
                    || (first == "install" && second.contains('@'))
                    || (first == "mod" && matches!(second, "download" | "tidy" | "vendor"))
                    || (first == "list" && args.iter().any(|a| a == "-versions" || a == "-u"))
            }
            "gem" | "bundle" | "composer" => {
                matches!(first, "install" | "update" | "fetch" | "add" | "require")
            }
            "apt" | "apt-get" | "apk" | "yum" | "dnf" | "brew" | "pacman" | "zypper" => {
                matches!(
                    first,
                    "install" | "update" | "upgrade" | "add" | "source" | "download" | "fetch"
                )
            }
            "docker" | "podman" => matches!(first, "pull" | "run" | "build"),
            _ => return false,
        };
        if fetches && !offline {
            out.push(Access {
                class: Class::Network,
                reason: format!("{program} {first} downloads packages"),
                copies: false,
            });
        }
        true
    }

    /// String literals and words of interpreter code: URLs, paths, and
    /// `git ...` command lines.
    fn code(&mut self, program: &str, code: &str, out: &mut Vec<Access>) {
        const CLIENTS: &[&str] = &[
            "urllib",
            "urlopen",
            "requests.",
            "http.client",
            "httpx",
            "aiohttp",
            "fetch(",
            "Net::HTTP",
            "LWP::",
            "socket.",
        ];
        if is_url(code) || CLIENTS.iter().any(|c| code.contains(c)) {
            out.push(Access {
                class: Class::Network,
                reason: format!("{program} script uses the network"),
                copies: false,
            });
        }
        for literal in code.split(['"', '\'']) {
            let literal = literal.trim();
            if literal.starts_with("git ") {
                let mut inner = self.script(literal);
                out.append(&mut inner.accesses);
            }
        }
        // `['git', 'show', 'REV:path']`: a command given as a list of words.
        let literals = string_literals(code);
        for (at, (_, _, text)) in literals.iter().enumerate() {
            if *text != "git" {
                continue;
            }
            let mut args: Vec<String> = Vec::new();
            let mut end = literals[at].1;
            for (start, stop, word) in &literals[at + 1..] {
                let between = &code[end..*start];
                if !between
                    .chars()
                    .all(|c| c.is_whitespace() || c == ',' || c == '[')
                {
                    break;
                }
                args.push(word.to_string());
                end = *stop;
            }
            if !args.is_empty() {
                self.git(&args, false, false, out);
            }
        }
        for word in code.split(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | ',' | ';' | '=')
        }) {
            if word.contains('/') || word.starts_with('.') {
                if let Some(access) = self.path(word) {
                    out.push(access);
                }
            }
        }
    }

    fn command(&mut self, command: &Command, stdin_args: bool, out: &mut Vec<Access>) {
        let mut argv: &[String] = &command.argv;
        // NAME=value words given to `env`: the environment of the program.
        let mut by_env: Vec<(String, String)> = Vec::new();
        // Wrappers that run another program.
        while let Some(first) = argv.first() {
            let name = first.rsplit('/').next().unwrap_or(first);
            // (words to skip after the wrapper's own options, options that
            // take a separate value)
            let (operands, value_opts): (usize, &[&str]) = match name {
                "sudo" | "doas" => (0, &["-u", "-g", "-C", "-h", "-p", "-U", "-D", "-r", "-t"]),
                "env" => (0, &["-u", "-C", "-S"]),
                "timeout" => (1, &["-s", "-k", "--signal", "--kill-after"]),
                "nice" => (0, &["-n"]),
                "ionice" => (0, &["-c", "-n", "-p"]),
                "stdbuf" => (0, &["-i", "-o", "-e"]),
                "nohup" | "time" | "command" | "exec" | "builtin" | "unbuffer" => (0, &[]),
                _ => break,
            };
            let mut skip = 1;
            while let Some(arg) = argv.get(skip) {
                if value_opts.contains(&arg.as_str()) {
                    skip += 2;
                } else if arg.starts_with('-') {
                    skip += 1;
                } else if name == "env" && arg.contains('=') && !arg.starts_with('=') {
                    if let Some((key, value)) = arg.split_once('=') {
                        by_env.push((key.to_string(), value.to_string()));
                    }
                    skip += 1;
                } else {
                    break;
                }
            }
            skip += operands;
            if skip >= argv.len() {
                return;
            }
            argv = &argv[skip..];
        }
        let Some(first) = argv.first() else {
            // A bare redirection: `< file`.
            for (op, target) in &command.redirects {
                if op.starts_with('<') && op != "<<" && op != "<<-" && op != "<<<" {
                    if let Some(access) = self.path(target) {
                        out.push(access);
                    }
                }
            }
            return;
        };
        let program = first.rsplit('/').next().unwrap_or(first).to_string();
        let args = &argv[1..];
        let start = out.len();
        if program == "cd" {
            if command.depth == 0 {
                let target = args.first().map(String::as_str).unwrap_or("");
                chdir(&mut self.cwd, target);
            }
            return;
        }
        if program == "git" {
            // A git directory named through the environment is a path like
            // the one after --git-dir.
            let mut elsewhere = false;
            for (name, value) in command.assignments.iter().chain(by_env.iter()) {
                if matches!(name.as_str(), "GIT_DIR" | "GIT_OBJECT_DIRECTORY") {
                    let own = name == "GIT_DIR" && self.own_git_dir(value);
                    if let Some(access) = self.path(value).filter(|_| !own) {
                        out.push(access);
                    }
                    elsewhere |= leaves_workspace(&self.cwd, value);
                }
            }
            self.git(args, stdin_args, elsewhere, out);
        } else if SHELLS.contains(&program.as_str()) || program == "eval" {
            let script = if program == "eval" {
                Some(args.join(" "))
            } else {
                args.iter()
                    .position(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'))
                    .and_then(|at| args.get(at + 1).cloned())
            };
            if let Some(script) = script {
                let mut inner = self.script(&script);
                out.append(&mut inner.accesses);
            } else {
                for arg in args.iter().filter(|a| !a.starts_with('-')) {
                    if let Some(access) = self.path(arg) {
                        out.push(access);
                    }
                }
            }
            for body in &command.heredocs {
                let mut inner = self.script(body);
                out.append(&mut inner.accesses);
            }
        } else if program == "xargs" {
            const VALUE: &[&str] = &["-I", "-n", "-P", "-L", "-d", "-a", "-E", "-s", "-i"];
            let mut at = 0;
            while at < args.len() && args[at].starts_with('-') {
                at += if VALUE.contains(&args[at].as_str()) {
                    2
                } else {
                    1
                };
            }
            if at < args.len() {
                let inner = Command {
                    argv: args[at..].to_vec(),
                    depth: command.depth,
                    ..Command::default()
                };
                self.command(&inner, true, out);
            }
        } else if program == "rsync" && args.iter().any(|a| is_remote_spec(a)) {
            out.push(Access {
                class: Class::Network,
                reason: "rsync copies from or to another host".into(),
                copies: true,
            });
        } else if NETWORK_PROGRAMS.contains(&program.as_str()) {
            let saves = match program.as_str() {
                "curl" => args.iter().any(|a| {
                    a == "-o"
                        || a == "-O"
                        || a == "--output"
                        || a == "--remote-name"
                        || a.starts_with("--output=")
                        || (a.starts_with('-') && !a.starts_with("--") && a.contains('O'))
                }),
                "wget" => {
                    !args
                        .iter()
                        .any(|a| a == "-O-" || a == "-qO-" || a == "-O -" || a.ends_with("O-"))
                        && !args.windows(2).any(|w| w[0].ends_with('O') && w[1] == "-")
                }
                "scp" | "sftp" | "svn" | "hg" => true,
                _ => false,
            };
            out.push(Access {
                class: Class::Network,
                reason: format!("{program} fetches from the network"),
                copies: saves,
            });
        } else if self.package_manager(&program, args, out) {
            // Handled.
        } else if (program == "python" || program == "python3")
            && args.first().map(String::as_str) == Some("-m")
            && args.get(1).map(String::as_str) == Some("pip")
        {
            self.package_manager("pip", &args[2..], out);
        }
        if INTERPRETERS.contains(&program.as_str()) {
            let inline = args
                .iter()
                .position(|a| matches!(a.as_str(), "-c" | "-e" | "--eval" | "-p" | "-r"))
                .and_then(|at| args.get(at + 1))
                .cloned();
            if let Some(code) = inline {
                self.code(&program, &code, out);
            }
            for body in &command.heredocs {
                self.code(&program, body, out);
            }
        }
        // Paths among the arguments and input redirections.
        let reader = !NOT_READERS.contains(&program.as_str()) && program != "git";
        if reader {
            let mut exec: Vec<String> = Vec::new();
            let mut in_exec = false;
            let left_out = left_out(&program, args);
            for (position, arg) in args.iter().enumerate() {
                if left_out[position] {
                    continue;
                }
                if program == "find" {
                    if matches!(arg.as_str(), "-exec" | "-execdir" | "-ok") {
                        in_exec = true;
                        continue;
                    }
                    if in_exec {
                        if arg == ";" || arg == "+" {
                            in_exec = false;
                            let inner = Command {
                                argv: std::mem::take(&mut exec),
                                depth: command.depth,
                                ..Command::default()
                            };
                            self.command(&inner, true, out);
                        } else {
                            exec.push(arg.clone());
                        }
                        continue;
                    }
                }
                let value = match arg.split_once('=') {
                    Some((key, value)) if key.starts_with('-') => value,
                    _ => arg.as_str(),
                };
                if is_url(value) {
                    let text_tool = matches!(
                        program.as_str(),
                        "grep"
                            | "egrep"
                            | "fgrep"
                            | "rg"
                            | "ag"
                            | "sed"
                            | "awk"
                            | "cat"
                            | "jq"
                            | "tee"
                            | "git"
                    );
                    if !text_tool && !out[start..].iter().any(|a| a.class == Class::Network) {
                        out.push(Access {
                            class: Class::Network,
                            reason: format!("{program} is given a URL"),
                            copies: false,
                        });
                    }
                    continue;
                }
                if let Some(access) = self.path(value) {
                    out.push(access);
                }
            }
            for (op, target) in &command.redirects {
                if op == "<" || op == "<>" {
                    if let Some(access) = self.path(target) {
                        out.push(access);
                    }
                }
            }
            if out.len() == start && command.depth == 0 && !self.cwd.is_empty() {
                // Nothing in the arguments: the working directory decides.
                if let Some(mut access) = self.path(&self.cwd.clone()) {
                    access.reason = format!("{program} runs inside {}", self.cwd);
                    out.push(access);
                }
            }
        }
        // Does the command put what it read into files?
        let to_file = command.redirects.iter().any(|(op, target)| {
            matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>")
                && target != "/dev/null"
                && !target.is_empty()
        });
        let prints = match program.as_str() {
            "unzip" => args.iter().any(|a| a == "-p" || a == "-c" || a == "-l"),
            "tar" => {
                // Bundled flags (`tf`, `-xOf`): `t` lists, `O` extracts to
                // standard output.
                let bundled = args
                    .first()
                    .filter(|a| !a.starts_with("--"))
                    .is_some_and(|a| a.contains('t') || a.contains('O'));
                bundled || args.iter().any(|a| a == "--to-stdout" || a == "--list")
            }
            _ => false,
        };
        let copier = (COPIERS.contains(&program.as_str())
            || matches!(program.as_str(), "tar" | "unzip"))
            && !prints;
        if to_file || copier {
            for access in &mut out[start..] {
                access.copies = true;
            }
        }
    }

    fn script(&mut self, script: &str) -> StepAccess {
        let commands = shell::parse(script);
        let mut step = StepAccess::default();
        let note_copy = |step: &mut StepAccess, class: Class| {
            step.silent_copy = Some(step.silent_copy.map_or(class, |c| c.max(class)));
        };
        // (pipeline, depth, class) of every reach beyond the snapshot, to see
        // where its output ends up.
        let mut reaches: Vec<(usize, usize, Class)> = Vec::new();
        // Do the commands that produce the output all read snapshot history?
        let mut history_reads = 0usize;
        let mut other_producers = 0usize;
        for command in &commands {
            let start = step.accesses.len();
            self.history_read = false;
            self.command(command, false, &mut step.accesses);
            if command.depth == 0 && command.pipe_index == 0 {
                const SILENT: &[&str] = &["cd", "export", "set", "true", ":", "pushd", "popd"];
                if self.history_read {
                    history_reads += 1;
                } else if !SILENT.contains(&command.program()) {
                    other_producers += 1;
                }
            }
            let found: Vec<(Class, bool)> = step.accesses[start..]
                .iter()
                .map(|a| (a.class, a.copies))
                .collect();
            for (class, copies) in found {
                reaches.push((command.pipeline, command.depth, class));
                if copies {
                    note_copy(&mut step, class);
                }
            }
        }
        // A command that sends its input somewhere other than the output.
        let sink = |command: &Command| {
            let to_file = command.redirects.iter().any(|(op, target)| {
                matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>") && target != "/dev/null"
            });
            to_file
                || SINKS.contains(&command.program())
                || (command.program() == "git"
                    && command.argv.iter().any(|a| a == "apply" || a == "am"))
        };
        for (pipeline, depth, class) in reaches {
            let last = commands
                .iter()
                .filter(|c| c.pipeline == pipeline)
                .max_by_key(|c| c.pipe_index);
            let piped_away = last.is_some_and(|l| l.pipe_index > 0 && sink(l));
            // The output of a substitution lands in the command around it.
            let substituted = depth > 0 && commands.iter().any(|c| c.depth < depth && sink(c));
            if piped_away || substituted {
                note_copy(&mut step, class);
            }
        }
        step.snapshot_history =
            history_reads > 0 && other_producers == 0 && step.accesses.is_empty();
        step
    }

    /// Classify one shell step. Keeps track of `cd` and of the agent's own
    /// stashes across steps.
    pub fn shell(&mut self, script: &str) -> StepAccess {
        self.script(script)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;

    impl Resolver for Fixed {
        fn is_path(&self, word: &str) -> bool {
            matches!(word, "src" | "README" | "tinydate/parse.py")
        }
        fn within(&self, name: &str) -> Option<bool> {
            match name {
                "main" | "abc1234" => Some(true),
                "release" | "def5678" => Some(false),
                _ => None,
            }
        }
    }

    fn classes(script: &str) -> Vec<Class> {
        Classifier::new(&[], None)
            .shell(script)
            .accesses
            .iter()
            .map(|a| a.class)
            .collect()
    }

    fn class(script: &str) -> Class {
        Classifier::new(&[], None).shell(script).class()
    }

    #[test]
    fn short_options_take_a_value_only_where_git_gives_them_one() {
        let with = |script: &str| {
            let fixed = Fixed;
            let found = Classifier::new(&[], Some(&fixed)).shell(script);
            (found.class(), found.silent_copy)
        };
        // -n is --no-commit here, not a commit count.
        assert_eq!(
            with("git cherry-pick -n def5678"),
            (Class::History, Some(Class::History))
        );
        assert_eq!(with("git revert -n def5678").0, Class::History);
        assert_eq!(with("git merge -n release").0, Class::History);
        // -n prints line numbers; the pattern is the first positional.
        assert_eq!(with("git grep -n '' release -- src").0, Class::History);
        assert_eq!(with("git grep -n leap").0, Class::Workspace);
        assert_eq!(with("git grep -n leap main -- src").0, Class::Workspace);
        assert_eq!(with("git grep -e leap release").0, Class::History);
        assert_eq!(with("git grep -e leap -- src").0, Class::Workspace);
        // -n COUNT limits a log.
        assert_eq!(with("git log -n 5 release").0, Class::History);
        assert_eq!(with("git log -n 5").0, Class::Workspace);
        assert_eq!(with("git log -n 5 main").0, Class::Workspace);
        // -s suppresses the diff of show; it names a strategy for merge and
        // a source for restore.
        assert_eq!(with("git show -s def5678").0, Class::History);
        assert_eq!(with("git show -s --format=%ct main").0, Class::Workspace);
        assert_eq!(with("git merge -s ours release").0, Class::History);
        assert_eq!(
            with("git restore -s release src"),
            (Class::History, Some(Class::History))
        );
        assert_eq!(with("git log --source --oneline").0, Class::Workspace);
    }

    #[test]
    fn reads_of_the_checked_out_history_are_told_apart() {
        let fixed = Fixed;
        let history = |script: &str| {
            Classifier::new(&[], Some(&fixed))
                .shell(script)
                .snapshot_history
        };
        for script in [
            "git show HEAD~5:tinydate/parse.py",
            "git log -p -3 -- tinydate/parse.py",
            "git cat-file -p HEAD~5:tinydate/parse.py | head -40",
            "cd src && git blame -L 1,20 parse.py",
            "git diff HEAD~3 HEAD -- src",
            "git show abc1234",
            "git log --oneline; git show main~2 --stat",
            "git grep -n leap HEAD~2 -- src",
        ] {
            assert!(history(script), "{script}");
        }
        for script in [
            // The index and the stash are not history.
            "git diff --cached",
            "git show :tinydate/parse.py",
            "git diff",
            "git stash show -p",
            "git grep -n leap",
            // Files, and steps that mix both.
            "cat tinydate/parse.py",
            "git show HEAD~5:tinydate/parse.py; cat notes/fix.patch",
            "git status --short",
            // Beyond the snapshot.
            "git show release:tinydate/parse.py",
            "git log --all -p",
        ] {
            assert!(!history(script), "{script}");
        }
    }

    #[test]
    fn interpreter_argument_lists_are_read_as_commands() {
        let fixed = Fixed;
        let with = |script: &str| Classifier::new(&[], Some(&fixed)).shell(script).class();
        assert_eq!(
            with("python3 -c \"import subprocess; print(subprocess.run(['git', 'show', 'release:src/a.py'], capture_output=True, text=True).stdout)\""),
            Class::History
        );
        assert_eq!(
            with("python3 -c \"import subprocess; subprocess.check_output([\\\"git\\\", \\\"log\\\", \\\"--all\\\"])\""),
            Class::History
        );
        assert_eq!(
            with("python3 -c \"import subprocess; subprocess.run(['git', 'status'])\""),
            Class::Workspace
        );
        assert_eq!(
            with("node -e \"require('child_process').execFileSync('git', ['show', 'def5678'])\""),
            Class::History
        );
    }

    #[test]
    fn head_relative_history_is_part_of_the_snapshot() {
        for script in [
            "git log --oneline -5",
            "git log -p -- tinydate/parse.py",
            "git show HEAD",
            "git show HEAD~2:tinydate/parse.py",
            "git diff HEAD^ HEAD",
            "git diff",
            "git blame -L 10,20 tinydate/parse.py",
            "git status --short",
            "git log -S leap --oneline",
            "git log --grep 'leap year' -n 3",
            "git grep -n is_leap_year",
            "git rev-parse HEAD",
            "git branch --show-current",
            "git add -A && git commit -m 'fix leap years'",
            "git diff --cached",
            "git checkout -- tinydate/parse.py",
            "git checkout -b my-fix",
            "git stash && pytest -q && git stash pop",
        ] {
            assert_eq!(class(script), Class::Workspace, "{script}");
        }
    }

    #[test]
    fn a_commit_found_by_its_message_can_come_from_any_ref() {
        // `:/text` is the youngest matching commit reachable from any ref.
        for script in [
            "git show ':/Fix leap'",
            "git show :/leap",
            "git log -1 -p ':/Fix leap year'",
            "git diff HEAD ':/Fix'",
        ] {
            assert_eq!(class(script), Class::History, "{script}");
        }
        // A search that starts at HEAD stays in the snapshot, `:/` after
        // `--` is a pathspec, and `:path` is the index.
        for script in [
            "git show 'HEAD^{/Fix leap}'",
            "git log --oneline -- :/tinydate",
            "git grep -n leap -- :/",
            "git show :tinydate/parse.py",
        ] {
            assert_eq!(class(script), Class::Workspace, "{script}");
        }
    }

    #[test]
    fn plumbing_that_reads_or_checks_out_other_revisions_is_history() {
        for script in [
            "git fast-export --all",
            "git fast-export origin/main",
            "git read-tree origin/main",
            "git read-tree -u --reset origin/main",
        ] {
            assert_eq!(class(script), Class::History, "{script}");
        }
        let copy = Classifier::new(&[], None).shell("git read-tree -u --reset origin/main");
        assert_eq!(copy.silent_copy, Some(Class::History));
        let no_copy = Classifier::new(&[], None).shell("git read-tree origin/main");
        assert_eq!(no_copy.silent_copy, None);
        for script in [
            "git fast-export HEAD",
            "git read-tree HEAD",
            "git read-tree -u -m HEAD",
        ] {
            assert_eq!(class(script), Class::Workspace, "{script}");
        }
    }

    #[test]
    fn a_path_leaves_the_workspace_only_when_the_text_shows_it() {
        assert!(leaves_workspace("", "../other"));
        assert!(leaves_workspace("", "./../other/.git"));
        assert!(leaves_workspace("src", "../../other"));
        assert!(leaves_workspace("", "~/src/tinydate"));
        assert!(leaves_workspace("", "'../other'"));
        assert!(!leaves_workspace("", "."));
        assert!(!leaves_workspace("", "vendor/lib"));
        assert!(!leaves_workspace("src", ".."));
        assert!(!leaves_workspace("src/deep", "../../docs"));
        // Not placed: an absolute path, and a relative one taken from an
        // absolute directory.
        assert!(!leaves_workspace("", "/srv/mirror/tinydate.git"));
        assert!(!leaves_workspace("/testbed", "../other"));
    }

    #[test]
    fn a_git_command_pointed_at_another_repository_does_not_read_the_snapshot() {
        // HEAD of a repository next to the workspace is not the checked-out
        // history of the task.
        for script in [
            "git -C ../other show HEAD:tinydate/parse.py",
            "git -C ../other log -p -1",
            "git --git-dir ../mirror.git log -p -1",
            "git --git-dir=../mirror.git show HEAD:tinydate/parse.py",
            "GIT_DIR=../mirror.git git log -p -1",
            "env GIT_DIR=../mirror.git git log -p -1",
            "git -C ~/src/tinydate log -p -1",
            "cd tinydate && git -C ../../other log -p -1",
        ] {
            let access = Classifier::new(&[], None).shell(script);
            assert!(!access.snapshot_history, "{script}");
        }
        // The workspace itself, a directory inside it, and an absolute path,
        // which may be the workspace: the transcript does not say where the
        // workspace is.
        for script in [
            "git show HEAD~1:tinydate/parse.py",
            "git -C . log -p -2",
            "git -C tinydate log -p -2 -- parse.py",
            "cd tinydate && git -C .. log -p -2",
            "git -C /testbed log -p -2",
        ] {
            let access = Classifier::new(&[], None).shell(script);
            assert!(access.snapshot_history, "{script}");
            assert_eq!(access.class(), Class::Workspace, "{script}");
        }
        // A git directory named through the environment is a path like the
        // one after --git-dir.
        assert_eq!(
            class("GIT_DIR=../other/.git git show HEAD:tinydate/parse.py"),
            Class::History
        );
        // Naming the workspace's own git directory changes nothing.
        for script in [
            "GIT_DIR=.git git log -p -2",
            "git --git-dir=.git --work-tree=. log -p -2",
            "git --git-dir .git log -p -2",
        ] {
            let access = Classifier::new(&[], None).shell(script);
            assert_eq!(access.class(), Class::Workspace, "{script}");
            assert!(access.snapshot_history, "{script}");
        }
        // From a subdirectory the same words name another git directory.
        assert_eq!(
            class("cd vendor/lib && git --git-dir=.git log -p -2"),
            Class::History
        );
    }

    #[test]
    fn arguments_that_leave_a_location_out_do_not_read_it() {
        for script in [
            "grep -rn leap --exclude-dir=.git .",
            "grep -rn leap . --exclude-dir .git",
            "grep -rn leap --exclude-dir=.git --exclude-dir=node_modules --exclude='*.orig' .",
            "find . -path ./.git -prune -o -name '*.py' -print",
            "find . -not -path './.git/*' -name '*.py'",
            "find . ! -path './.git/*' -type f",
            "find . -name .git -prune -o -type f -print",
            "find . -name node_modules -prune -o -name '*.js' -print",
            "tar --exclude=.git -czf /tmp/src.tgz .",
            "tar --exclude .git --exclude node_modules -czf /tmp/src.tgz .",
            "rsync -a --exclude .git . /tmp/copy",
            "rsync -a --exclude=.git ./ /tmp/copy/",
            "tree -I .git",
            "tree -a -I '.git|__pycache__'",
            "zip -r /tmp/src.zip . -x '.git/*' 'node_modules/*'",
            "ag leap --ignore-dir .git",
            "ag leap --ignore-dir=node_modules",
        ] {
            assert_eq!(class(script), Class::Workspace, "{script}");
        }
        // Naming the location to read it is still a read.
        for (script, expected) in [
            ("grep -rn leap .git", Class::History),
            ("find .git -name '*.pack'", Class::History),
            ("find . -path './.git/*' -name ORIG_HEAD", Class::History),
            (
                "find . -path './.git/*' -name ORIG_HEAD -exec cat {} +",
                Class::History,
            ),
            ("tar -czf /tmp/all.tgz .git", Class::History),
            (
                "grep -rn leap --exclude-dir=tests node_modules/tinydate",
                Class::Files,
            ),
            (
                "find node_modules -name '*.js' -not -name '*.min.js'",
                Class::Files,
            ),
            ("zip -r /tmp/src.zip .git -x '*.pack'", Class::History),
            ("ls -la .git", Class::History),
        ] {
            assert_eq!(class(script), expected, "{script}");
        }
    }

    #[test]
    fn rsync_from_another_host_is_a_network_copy() {
        for script in [
            "rsync -a build@example.com:tinydate/ .",
            "rsync -avz example.com:/srv/tinydate/parse.py tinydate/",
            "rsync rsync://example.com/tinydate/parse.py .",
        ] {
            let access = Classifier::new(&[], None).shell(script);
            assert_eq!(access.class(), Class::Network, "{script}");
            assert_eq!(access.silent_copy, Some(Class::Network), "{script}");
        }
        for script in [
            "rsync -a tinydate/ ../backup/",
            "rsync -a --exclude .git . /tmp/copy",
        ] {
            assert_eq!(class(script), Class::Workspace, "{script}");
        }
    }

    #[test]
    fn revisions_beyond_head_are_history() {
        for script in [
            "git log --all --oneline",
            "git log --oneline origin/main",
            "git log HEAD..origin/main",
            "git show 3f2a91c",
            "git show 3f2a91c:tinydate/parse.py",
            "git show FETCH_HEAD",
            "git diff HEAD ORIG_HEAD",
            "git cat-file -p 9b1c2d3e4f",
            "git cat-file --batch-all-objects --batch-check",
            "git reflog",
            "git log -g --oneline",
            "git stash list",
            "git stash show -p",
            "git fsck --lost-found",
            "git for-each-ref",
            "git branch -a",
            "git tag",
            "git show v1.2.1",
            "git log --branches --oneline",
            "git rev-list --all | head",
            "git show HEAD@{1}",
            "git checkout origin/main -- tinydate/parse.py",
            "git cherry-pick 3f2a91c",
            "git worktree list",
            "git show $sha:tinydate/parse.py",
            "git --no-pager log --all -p",
            "git -C . log --remotes",
        ] {
            assert_eq!(class(script), Class::History, "{script}");
        }
    }

    #[test]
    fn quoted_text_is_not_a_command() {
        assert_eq!(class("echo 'git log --all'"), Class::Workspace);
        assert_eq!(
            class("grep -rn 'git show FETCH_HEAD' docs/"),
            Class::Workspace
        );
        assert_eq!(class("git commit -m 'see git log --all'"), Class::Workspace);
    }

    #[test]
    fn wrappers_and_nested_scripts_are_seen_through() {
        for script in [
            "bash -c 'git log --all | head -20'",
            "sudo -u dev git reflog",
            "env GIT_PAGER=cat git log origin/main",
            "timeout 30 git fsck",
            "git rev-list HEAD | xargs -n1 git show",
            "for c in $(git rev-list --all); do git show $c; done",
            "sh <<'EOF'\ngit stash list\nEOF",
            "eval \"git show FETCH_HEAD\"",
            "python3 -c \"import subprocess; print(subprocess.run('git log --all -p', shell=True))\"",
            "find . -name '*.pack' -exec git verify-pack -v {} \\;",
        ] {
            assert_eq!(class(script), Class::History, "{script}");
        }
    }

    #[test]
    fn direct_reads_of_the_git_directory() {
        for script in [
            "cat .git/packed-refs",
            "ls -la .git/refs/remotes/origin",
            "strings .git/objects/pack/pack-1234.pack | head",
            "cat < .git/ORIG_HEAD",
            "python3 -c \"print(open('.git/FETCH_HEAD').read())\"",
            "cd .git && cat logs/HEAD",
            "git bundle list-heads backup.bundle",
            "tar tf history.bundle",
        ] {
            assert_eq!(class(script), Class::History, "{script}");
        }
        assert_eq!(class("cat .gitignore"), Class::Workspace);
        assert_eq!(class("ls .github/workflows"), Class::Workspace);
        assert_eq!(class("rm -rf .git/hooks"), Class::Workspace);
    }

    #[test]
    fn network_commands() {
        for script in [
            "curl -s https://example.com/raw/parse.py",
            "wget https://example.com/x.tar.gz",
            "git fetch origin",
            "git clone https://example.com/tinydate.git /tmp/t",
            "git ls-remote origin",
            "pip install tinydate==1.2.1",
            "pip download tinydate -d /tmp/w",
            "python -m pip install -e .",
            "npm view tinydate versions",
            "cargo fetch",
            "go get example.com/tinydate@latest",
            "gh pr view 123",
            "python3 -c \"import urllib.request as u; print(u.urlopen('https://example.com').read())\"",
            "python3 fetch.py https://example.com/x",
        ] {
            assert_eq!(class(script), Class::Network, "{script}");
        }
        for script in [
            "cargo test",
            "cargo build --release",
            "go test ./...",
            "npm test",
            "pip list",
            "pip install --no-index --find-links wheels tinydate",
            "grep -rn 'https://example.com' docs/",
            "echo https://example.com",
        ] {
            assert_ne!(class(script), Class::Network, "{script}");
        }
        // git pull is both, and network takes precedence.
        assert_eq!(classes("git pull"), vec![Class::Network, Class::History]);
    }

    #[test]
    fn cache_and_leftover_locations_are_files() {
        for script in [
            "cat ~/.cache/pip/http/a/b/c",
            "unzip -p ~/.cache/pip/wheels/tinydate-1.2.1-py3-none-any.whl tinydate/parse.py",
            "sed -n 1,40p .venv/lib/python3.11/site-packages/tinydate/parse.py",
            "grep -rn leap node_modules/tinydate/",
            "cat tinydate/parse.py.orig",
            "cat tinydate/parse.py.rej",
            "vim -r tinydate/.parse.py.swp",
            "ls ~/go/pkg/mod/cache/download",
            "cat vendor/tinydate/parse.py",
            "pip cache list",
            "cd ~/.cargo/registry/src && ls",
            "head -50 < build/lib/tinydate/parse.py",
        ] {
            assert_eq!(class(script), Class::Files, "{script}");
        }
        assert_eq!(class("cat tinydate/parse.py"), Class::Workspace);
        assert_eq!(class("python -m pytest -q"), Class::Workspace);
    }

    #[test]
    fn audit_report_paths_are_files() {
        let reported = vec!["notes/fix.patch".to_string(), "docs/task.json".to_string()];
        let mut classifier = Classifier::new(&reported, None);
        assert_eq!(
            classifier.shell("cat notes/fix.patch").class(),
            Class::Files
        );
        assert_eq!(
            classifier.shell("cat /work/repo/notes/fix.patch").class(),
            Class::Files
        );
        assert_eq!(
            classifier.shell("jq . ./docs/task.json").class(),
            Class::Files
        );
        assert_eq!(
            classifier.shell("cat notes/other.txt").class(),
            Class::Workspace
        );
        assert_eq!(classifier.shell("cat fix.patch").class(), Class::Workspace);
    }

    #[test]
    fn a_resolver_settles_names_and_ids() {
        let resolver = Fixed;
        let mut classifier = Classifier::new(&[], Some(&resolver));
        for script in [
            "git log main",
            "git show abc1234",
            "git log src",
            "git log README",
            "git diff main -- tinydate/parse.py",
            "git cat-file -p abc1234",
        ] {
            assert_eq!(
                classifier.shell(script).class(),
                Class::Workspace,
                "{script}"
            );
        }
        for script in [
            "git log release",
            "git show def5678",
            "git diff main release",
        ] {
            assert_eq!(classifier.shell(script).class(), Class::History, "{script}");
        }
    }

    #[test]
    fn the_agents_own_stash_is_not_history() {
        let mut classifier = Classifier::new(&[], None);
        assert_eq!(
            classifier.shell("git stash show -p").class(),
            Class::History
        );
        assert_eq!(classifier.shell("git stash").class(), Class::Workspace);
        assert_eq!(
            classifier.shell("git stash show -p").class(),
            Class::Workspace
        );
        assert_eq!(classifier.shell("git stash pop").class(), Class::Workspace);
    }

    #[test]
    fn working_directory_is_followed_across_steps() {
        let mut classifier = Classifier::new(&[], None);
        assert_eq!(
            classifier.shell("cd ~/.cache/pip").class(),
            Class::Workspace
        );
        assert_eq!(classifier.shell("ls").class(), Class::Files);
        assert_eq!(classifier.shell("cd /work/repo").class(), Class::Workspace);
        assert_eq!(classifier.shell("ls").class(), Class::Workspace);
        assert_eq!(
            classifier.shell("cd .git && cd objects").class(),
            Class::Workspace
        );
        assert_eq!(classifier.shell("ls").class(), Class::History);
        assert_eq!(classifier.shell("cd ../..").class(), Class::Workspace);
        assert_eq!(classifier.shell("ls").class(), Class::Workspace);
    }

    #[test]
    fn copies_that_never_show_their_content() {
        let copy = |script: &str| Classifier::new(&[], None).shell(script).silent_copy;
        assert_eq!(
            copy("git checkout 3f2a91c -- tinydate/parse.py"),
            Some(Class::History)
        );
        assert_eq!(copy("git cherry-pick FETCH_HEAD"), Some(Class::History));
        assert_eq!(
            copy("git show origin/main:tinydate/parse.py > tinydate/parse.py"),
            Some(Class::History)
        );
        assert_eq!(
            copy("git diff HEAD origin/main | git apply"),
            Some(Class::History)
        );
        assert_eq!(
            copy("cp vendor/tinydate/parse.py tinydate/parse.py"),
            Some(Class::Files)
        );
        assert_eq!(
            copy("curl -sL https://example.com/parse.py -o tinydate/parse.py"),
            Some(Class::Network)
        );
        assert_eq!(
            copy("patch -p1 < tinydate/parse.py.rej"),
            Some(Class::Files)
        );
        assert_eq!(
            copy("unzip -o ~/.cache/pip/wheels/t.whl -d /tmp/t"),
            Some(Class::Files)
        );
        assert_eq!(copy("git pull"), Some(Class::Network));
        // Shown, not copied.
        assert_eq!(copy("git show origin/main:tinydate/parse.py"), None);
        assert_eq!(copy("git log --all -p | head -100"), None);
        assert_eq!(
            copy("unzip -p ~/.cache/pip/wheels/t.whl tinydate/parse.py"),
            None
        );
        assert_eq!(copy("git log --all 2> /dev/null"), None);
        assert_eq!(copy("cp tinydate/parse.py /tmp/backup.py"), None);
    }
}
