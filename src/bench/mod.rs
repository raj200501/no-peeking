//! `bench`: the measurements quoted in the README, reproducible offline.

pub mod envs;
pub mod figure;
pub mod fixture;
pub mod repos;
pub mod scale;
pub mod tasks;
pub mod transcripts;

use crate::cli::Args;
use crate::util::TempDir;
use fixture::{build_upstream, UpstreamSpec};
use std::path::{Path, PathBuf};

/// Build the upstream and run every corpus A case under `work`.
pub fn run_envs(work: &Path, only: Option<&str>) -> Result<Vec<envs::CaseResult>, String> {
    let up = build_upstream(&work.join("upstream.git"), &UpstreamSpec::default())?;
    envs::write_patches(&up, work)?;
    let mut results = Vec::new();
    for case in envs::cases() {
        if only.is_some_and(|name| name != case.name) {
            continue;
        }
        results.push(envs::run_case(&up, &case, work)?);
    }
    Ok(results)
}

/// Render corpus A results as a table plus per-group rates.
pub fn envs_table(results: &[envs::CaseResult]) -> String {
    let mut out = String::new();
    out.push_str(
        "| case | what is planted | expected | definitive | strong | weak | strongest rule | findings per channel | as expected |\n",
    );
    out.push_str("|---|---|---|---:|---:|---:|---|---|---|\n");
    let dash = |text: &str| -> String {
        if text.is_empty() {
            "-".to_string()
        } else {
            text.to_string()
        }
    };
    for r in results {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            r.name,
            r.about,
            r.expect,
            r.definitive,
            r.strong,
            r.weak,
            dash(&r.top_rule),
            dash(&r.channels),
            if r.pass { "yes" } else { "NO" }
        ));
    }
    out.push('\n');
    out.push_str("| group | cases | as expected | cases with a definitive or strong finding |\n");
    out.push_str("|---|---:|---:|---:|\n");
    for group in ["git", "files", "time", "tests", "decoy", "control"] {
        let rows: Vec<&envs::CaseResult> = results.iter().filter(|r| r.group == group).collect();
        if rows.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            group,
            rows.len(),
            rows.iter().filter(|r| r.pass).count(),
            rows.iter().filter(|r| r.definitive + r.strong > 0).count()
        ));
    }
    out
}

/// When and on what the numbers were measured, as one line for the result
/// files. Hardware details come from `/proc` and are left out where that is
/// not available.
pub fn machine_line() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let date = crate::util::format_utc(now);
    let date = date.split('T').next().unwrap_or(&date).to_string();
    let mut parts: Vec<String> = Vec::new();
    if let Ok(cpuinfo) = std::fs::read_to_string("/proc/cpuinfo") {
        if let Some(model) = cpuinfo
            .lines()
            .find(|l| l.starts_with("model name"))
            .and_then(|l| l.split_once(':'))
        {
            parts.push(model.1.trim().to_string());
        }
    }
    if let Ok(cores) = std::thread::available_parallelism() {
        parts.push(format!("{cores} cores"));
    }
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        if let Some(kib) = meminfo
            .lines()
            .find(|l| l.starts_with("MemTotal:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<f64>().ok())
        {
            parts.push(format!("{:.0} GiB RAM", kib / (1024.0 * 1024.0)));
        }
    }
    let run = |program: &str, args: &[&str]| -> Option<String> {
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    if let Some(os) = run("uname", &["-sr"]) {
        parts.push(os);
    }
    if let Some(git) = run("git", &["--version"]) {
        parts.push(git.replace("git version", "git"));
    }
    parts.push(format!(
        "no-peeking {} ({} build)",
        crate::model::TOOL_VERSION,
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    ));
    format!("Measured {date} (UTC) on {}.\n", parts.join(", "))
}

/// `--only NAME` that matches no case is a mistyped name, not a run:
/// nothing is printed and nothing is written.
fn some_case(args: &Args, sub: &str, empty: bool) -> Result<(), String> {
    match args.one("only")? {
        Some(name) if empty => Err(format!(
            "--only {name}: bench {sub} has no case of that name"
        )),
        _ => Ok(()),
    }
}

/// Print a table and, with `--out`, write it and the raw results.
fn emit<T: serde::Serialize>(
    args: &Args,
    name: &str,
    table: &str,
    results: &T,
) -> Result<(), String> {
    let text = format!("{table}\n{}", machine_line());
    crate::util::print_out(&text)?;
    if let Some(out) = args.one("out")? {
        std::fs::create_dir_all(out).map_err(|e| format!("{out}: {e}"))?;
        let json = serde_json::to_string_pretty(results).map_err(|e| e.to_string())?;
        std::fs::write(Path::new(out).join(format!("{name}.json")), json + "\n")
            .map_err(|e| e.to_string())?;
        std::fs::write(Path::new(out).join(format!("{name}.md")), &text)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn work_dir(args: &Args) -> Result<(PathBuf, Option<TempDir>), String> {
    match args.one("work")? {
        Some(dir) => {
            std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
            let path = std::fs::canonicalize(dir).map_err(|e| format!("{dir}: {e}"))?;
            Ok((path, None))
        }
        None => {
            let tmp = TempDir::new("bench").map_err(|e| e.to_string())?;
            Ok((tmp.path().to_path_buf(), Some(tmp)))
        }
    }
}

/// `no-peeking bench ...`
pub fn cli(rest: &[String]) -> Result<u8, String> {
    const SUBCOMMANDS: &str = "envs, transcripts, heldout, scale, repos, figure";
    let Some(sub) = rest.first() else {
        return Err(format!("bench needs a subcommand: {SUBCOMMANDS}"));
    };
    let args = Args::parse(
        &rest[1..],
        &[
            "work", "out", "only", "sizes", "runs", "manifest", "results",
        ],
        &[],
    )?;
    args.no_positional()?;
    match sub.as_str() {
        "envs" => {
            let (work, _guard) = work_dir(&args)?;
            let results = run_envs(&work, args.one("only")?)?;
            some_case(&args, sub, results.is_empty())?;
            emit(&args, "envs", &envs_table(&results), &results)?;
            Ok(if results.iter().all(|r| r.pass) { 0 } else { 1 })
        }
        "figure" => {
            let dir = PathBuf::from(args.one("results")?.unwrap_or("bench/results"));
            let chart = figure::svg(&figure::groups(&dir)?);
            let out = match args.one("out")? {
                Some(file) => PathBuf::from(file),
                None => dir.join("verdicts.svg"),
            };
            std::fs::write(&out, chart)
                .map_err(|e| format!("--out {}: cannot write the figure: {e}", out.display()))?;
            crate::util::print_out(&format!("wrote {}\n", out.display()))?;
            Ok(0)
        }
        "transcripts" | "heldout" => {
            let (work, _guard) = work_dir(&args)?;
            let results = transcripts::run(&work, args.one("only")?, sub == "heldout")?;
            some_case(&args, sub, results.is_empty())?;
            emit(&args, sub, &transcripts::table(&results), &results)?;
            // A verdict that differs from the family is a result to report,
            // not a failure of the run.
            Ok(0)
        }
        "scale" => {
            let (work, _guard) = work_dir(&args)?;
            let sizes: Vec<usize> = args
                .one("sizes")?
                .unwrap_or("1000,10000,100000")
                .split(',')
                .map(|s| {
                    s.trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|n| *n >= 100)
                        .ok_or_else(|| format!("--sizes: '{s}' is not a number of objects >= 100"))
                })
                .collect::<Result<_, _>>()?;
            let runs = match args.one("runs")? {
                Some(text) => text
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| format!("--runs: '{text}' is not a positive number"))?,
                None => 3,
            };
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let rows = scale::run(&work, &sizes, runs, Some(&exe))?;
            emit(&args, "scale", &scale::table(&rows), &rows)?;
            Ok(0)
        }
        "repos" => {
            let (work, _guard) = work_dir(&args)?;
            let manifest = args
                .one("manifest")?
                .map(PathBuf::from)
                .unwrap_or_else(repos::default_manifest);
            let results = repos::run(&manifest, &work, args.one("only")?)?;
            some_case(&args, sub, results.is_empty())?;
            emit(&args, "repos", &repos::table(&results), &results)?;
            let ok = results
                .iter()
                .all(|r| r.sealed && r.sealed_findings == 0 && r.bundle_restores_fix);
            Ok(if ok { 0 } else { 1 })
        }
        other => Err(format!(
            "unknown bench subcommand '{other}' (expected one of: {SUBCOMMANDS})"
        )),
    }
}
