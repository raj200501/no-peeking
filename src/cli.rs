//! Command-line interface. Exit codes: 0 clean, 1 findings, 2 usage or
//! internal error.

use crate::audit::{self, AuditOptions};
use crate::bench;
use crate::seal;
use crate::trace;
use crate::util::print_out;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub const USAGE: &str = "\
no-peeking: deterministic answer-leakage checks for coding benchmarks

USAGE:
  no-peeking audit --workspace DIR (--fix PATCH | --fix-commit SHA) [--cutoff DATE]
                   [--tests PATCH] [--include DIR]... [--strict] [--threshold F]
                   [--max-file-size BYTES] [--format text|json|sarif]
  no-peeking trace --transcript FILE --fix PATCH --final-patch PATCH
                   [--workspace DIR] [--base REV] [--audit REPORT.json]
                   [--transcript-format native|chat|blocks|trajectory]
                   [--format text|json]
  no-peeking seal --workspace DIR --out DIR --bundle FILE
                  [--fix PATCH] [--fix-commit SHA] [--tests PATCH] [--cutoff DATE]
                  [--exclude PATH]... [--reset-mtimes] [--keep-failed]
                  [--format text|json]
  no-peeking bench envs [--work DIR] [--out DIR] [--only NAME]
  no-peeking bench transcripts [--work DIR] [--out DIR] [--only NAME]
  no-peeking bench heldout [--work DIR] [--out DIR] [--only NAME]
  no-peeking bench scale [--work DIR] [--out DIR] [--sizes N,N,...] [--runs N]
  no-peeking bench repos [--manifest FILE] [--work DIR] [--out DIR] [--only NAME]
  no-peeking bench figure [--results DIR] [--out FILE]
  no-peeking --help | --version

audit   Find every place the reference fix is reachable in a task workspace.
        --fix PATCH        the reference fix as a unified diff
        --fix-commit SHA   the reference fix as a commit id (both may be given)
        --tests PATCH      hidden tests as a unified diff
        --cutoff DATE      YYYY-MM-DD (end of that UTC day), ISO 8601 or @unix
        --include DIR      also scan DIR (caches outside the workspace)
        --strict           report leftover history and caches even when their
                           content does not match the fix
trace   Attribute each added line of the agent's final patch to the
        observation it first appeared in, and classify the commands.
        --transcript FILE  tool calls and outputs (see docs/SCHEMA.md)
        --fix PATCH        the reference fix as a unified diff
        --final-patch PATCH  the patch the agent submitted
        --workspace DIR    the task workspace: line frequencies are counted
                           there and revisions are resolved against it
        --base REV         the commit the task started from (default: HEAD of
                           the workspace); name it when the agent may have
                           committed, reset or merged
        --audit REPORT     JSON report of `audit`; reads of the locations it
                           names count as reads of a leak location
        Verdict: derived, retrieved or mixed.
seal    Copy the workspace to --out without its leak channels, then audit
        the copy in strict mode and fail unless it is clean.
        --out DIR          the sealed copy; must not exist or be empty
        --bundle FILE      receives the original history (every ref), to be
                           restored at scoring time; never placed in the copy
        --fix, --fix-commit, --tests, --cutoff
                           as for audit: also verify the copy against them
        --exclude PATH     leave this untracked file or directory out
        --reset-mtimes     set every file time in the copy to the date of the
                           commit the task starts from
        --keep-failed      keep the copy and the bundle when verification fails
bench   Build the synthetic corpora, run the tool on them and report.
        envs           task environments with planted leaks, decoys and
                       controls, audited
        transcripts    scripted agent runs (derived, retrieved, mixed),
                       executed in real workspaces and traced
        heldout        the same for the scenarios written after the trace
                       rules were frozen
        scale          run time and memory of audit against the number of
                       objects in the store (--sizes, default
                       1000,10000,100000; --runs, default 3)
        repos          public projects from bench/manifest.json, pinned just
                       before a bug fix: naive workspace against sealed copy
                       (clones them: the one command that needs the network)
        figure         one chart of the committed results as SVG, from the
                       result files in --results (default bench/results)
                       to --out (default verdicts.svg in that directory)
        --work DIR     keep the generated repositories there
        --out DIR      write the table and the raw results there

EXIT CODES: 0 clean, 1 findings, 2 usage or internal error.
";

/// Parsed `--key value`, `--key=value` and `--flag` arguments.
#[derive(Debug, Default)]
pub struct Args {
    values: BTreeMap<String, Vec<String>>,
    flags: BTreeSet<String>,
    pub positional: Vec<String>,
}

impl Args {
    pub fn parse(args: &[String], value_opts: &[&str], flag_opts: &[&str]) -> Result<Args, String> {
        let mut parsed = Args::default();
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            i += 1;
            let Some(body) = arg.strip_prefix("--") else {
                parsed.positional.push(arg.clone());
                continue;
            };
            let (key, inline) = match body.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (body, None),
            };
            if flag_opts.contains(&key) {
                if inline.is_some() {
                    return Err(format!("--{key} does not take a value"));
                }
                parsed.flags.insert(key.to_string());
            } else if value_opts.contains(&key) {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        let v = args
                            .get(i)
                            .ok_or_else(|| format!("--{key} needs a value"))?
                            .clone();
                        i += 1;
                        v
                    }
                };
                parsed
                    .values
                    .entry(key.to_string())
                    .or_default()
                    .push(value);
            } else {
                return Err(format!("unknown option --{key}"));
            }
        }
        Ok(parsed)
    }

    pub fn one(&self, key: &str) -> Result<Option<&str>, String> {
        match self.values.get(key).map(Vec::as_slice) {
            None => Ok(None),
            Some([value]) => Ok(Some(value.as_str())),
            Some(_) => Err(format!("--{key} given more than once")),
        }
    }

    pub fn required(&self, key: &str) -> Result<&str, String> {
        self.one(key)?.ok_or_else(|| format!("--{key} is required"))
    }

    pub fn many(&self, key: &str) -> &[String] {
        self.values.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn flag(&self, key: &str) -> bool {
        self.flags.contains(key)
    }

    pub fn no_positional(&self) -> Result<(), String> {
        match self.positional.first() {
            Some(extra) => Err(format!("unexpected argument '{extra}'")),
            None => Ok(()),
        }
    }
}

fn format_of(args: &Args, allowed: &[&str]) -> Result<String, String> {
    let format = args.one("format")?.unwrap_or("text");
    if !allowed.contains(&format) {
        return Err(format!("--format must be one of: {}", allowed.join(", ")));
    }
    Ok(format.to_string())
}

/// Build audit options from parsed arguments (shared with `seal`).
pub fn audit_options(
    args: &Args,
    workspace: PathBuf,
    need_fix: bool,
) -> Result<AuditOptions, String> {
    let mut opts = AuditOptions::new(workspace);
    opts.fix_patch = args.one("fix")?.map(PathBuf::from);
    opts.fix_commit = args.one("fix-commit")?.map(str::to_string);
    opts.tests_patch = args.one("tests")?.map(PathBuf::from);
    opts.strict = args.flag("strict");
    if need_fix && opts.fix_patch.is_none() && opts.fix_commit.is_none() && !opts.strict {
        return Err("give the reference fix with --fix PATCH or --fix-commit SHA (or use --strict for a structural audit)".into());
    }
    if let Some(cutoff) = args.one("cutoff")? {
        opts.cutoff = Some(crate::util::parse_time(cutoff)?);
    }
    opts.include = args.many("include").iter().map(PathBuf::from).collect();
    if let Some(threshold) = args.one("threshold")? {
        let value: f64 = threshold
            .parse()
            .map_err(|_| "--threshold must be a number between 0 and 1".to_string())?;
        if !(0.0..=1.0).contains(&value) {
            return Err("--threshold must be a number between 0 and 1".into());
        }
        opts.threshold = value;
    }
    if let Some(size) = args.one("max-file-size")? {
        opts.max_file_size = size
            .parse()
            .map_err(|_| "--max-file-size must be a number of bytes".to_string())?;
    }
    Ok(opts)
}

fn cmd_audit(rest: &[String]) -> Result<u8, String> {
    let args = Args::parse(
        rest,
        &[
            "workspace",
            "fix",
            "fix-commit",
            "tests",
            "cutoff",
            "include",
            "threshold",
            "max-file-size",
            "format",
        ],
        &["strict"],
    )?;
    args.no_positional()?;
    let format = format_of(&args, &["text", "json", "sarif"])?;
    let workspace = PathBuf::from(args.required("workspace")?);
    let opts = audit_options(&args, workspace, true)?;
    let report = audit::run(&opts)?;
    match format.as_str() {
        "json" => print_out(&format!("{}\n", report.to_json()))?,
        "sarif" => print_out(&format!("{}\n", report.to_sarif()))?,
        _ => print_out(&report.to_text())?,
    }
    Ok(if report.clean { 0 } else { 1 })
}

fn cmd_trace(rest: &[String]) -> Result<u8, String> {
    let args = Args::parse(
        rest,
        &[
            "transcript",
            "fix",
            "final-patch",
            "workspace",
            "base",
            "audit",
            "transcript-format",
            "format",
        ],
        &[],
    )?;
    args.no_positional()?;
    let format = format_of(&args, &["text", "json"])?;
    let transcript_format = match args.one("transcript-format")? {
        Some(name) => Some(trace::transcript::Format::parse(name).ok_or_else(|| {
            "--transcript-format must be one of: native, chat, blocks, trajectory".to_string()
        })?),
        None => None,
    };
    let opts = trace::TraceOptions {
        transcript: PathBuf::from(args.required("transcript")?),
        fix: PathBuf::from(args.required("fix")?),
        final_patch: PathBuf::from(args.required("final-patch")?),
        workspace: args.one("workspace")?.map(PathBuf::from),
        base: args.one("base")?.map(str::to_string),
        audit: args.one("audit")?.map(PathBuf::from),
        format: transcript_format,
    };
    let report = trace::run(&opts)?;
    match format.as_str() {
        "json" => print_out(&format!("{}\n", report.to_json()))?,
        _ => print_out(&report.to_text())?,
    }
    Ok(if report.clean { 0 } else { 1 })
}

fn cmd_seal(rest: &[String]) -> Result<u8, String> {
    let args = Args::parse(
        rest,
        &[
            "workspace",
            "out",
            "bundle",
            "fix",
            "fix-commit",
            "tests",
            "cutoff",
            "exclude",
            "format",
        ],
        &["keep-failed", "reset-mtimes"],
    )?;
    args.no_positional()?;
    let format = format_of(&args, &["text", "json"])?;
    let cutoff = match args.one("cutoff")? {
        Some(text) => Some(crate::util::parse_time(text)?),
        None => None,
    };
    let opts = seal::SealOptions {
        workspace: PathBuf::from(args.required("workspace")?),
        out: PathBuf::from(args.required("out")?),
        bundle: PathBuf::from(args.required("bundle")?),
        fix_patch: args.one("fix")?.map(PathBuf::from),
        fix_commit: args.one("fix-commit")?.map(str::to_string),
        tests_patch: args.one("tests")?.map(PathBuf::from),
        cutoff,
        exclude: args.many("exclude").to_vec(),
        keep_failed: args.flag("keep-failed"),
        reset_mtimes: args.flag("reset-mtimes"),
    };
    let report = seal::run(&opts)?;
    match format.as_str() {
        "json" => print_out(&format!("{}\n", report.to_json()))?,
        _ => print_out(&report.to_text())?,
    }
    Ok(if report.sealed { 0 } else { 1 })
}

/// Run the command line. `Ok(code)` is the process exit code; `Err` is a
/// usage or internal error (exit code 2).
pub fn run(args: &[String]) -> Result<u8, String> {
    let Some(command) = args.first() else {
        return Err("missing command".into());
    };
    let rest = &args[1..];
    // `no-peeking audit --help`: the usage, whatever else is on the line.
    let known = matches!(command.as_str(), "audit" | "trace" | "seal" | "bench");
    if known && rest.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_out(USAGE)?;
        return Ok(0);
    }
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print_out(USAGE)?;
            Ok(0)
        }
        "-V" | "--version" => {
            print_out(&format!("no-peeking {}\n", crate::model::TOOL_VERSION))?;
            Ok(0)
        }
        "audit" => cmd_audit(rest),
        "trace" => cmd_trace(rest),
        "seal" => cmd_seal(rest),
        "bench" => bench::cli(rest),
        other => Err(format!("unknown command '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_values_flags_and_inline_forms() {
        let args = Args::parse(
            &strings(&[
                "--workspace",
                "ws",
                "--format=json",
                "--strict",
                "--include",
                "a",
                "--include",
                "b",
            ]),
            &["workspace", "format", "include"],
            &["strict"],
        )
        .unwrap();
        assert_eq!(args.required("workspace").unwrap(), "ws");
        assert_eq!(args.one("format").unwrap(), Some("json"));
        assert!(args.flag("strict"));
        assert_eq!(args.many("include").len(), 2);
    }

    #[test]
    fn rejects_unknown_repeated_and_missing() {
        assert!(Args::parse(&strings(&["--nope"]), &[], &[]).is_err());
        assert!(Args::parse(&strings(&["--workspace"]), &["workspace"], &[]).is_err());
        let args = Args::parse(&strings(&["--fix", "a", "--fix", "b"]), &["fix"], &[]).unwrap();
        assert!(args.one("fix").is_err());
        assert!(args.required("workspace").is_err());
    }

    #[test]
    fn usage_errors_are_errors() {
        assert!(run(&[]).is_err());
        assert!(run(&strings(&["frobnicate"])).is_err());
        assert!(run(&strings(&["audit"])).is_err());
        assert!(run(&strings(&[
            "audit",
            "--workspace",
            ".",
            "--format",
            "xml",
            "--strict"
        ]))
        .is_err());
        assert_eq!(run(&strings(&["--version"])).unwrap(), 0);
    }
}
