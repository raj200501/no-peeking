//! End-to-end checks of `no-peeking trace` through the binary: file inputs,
//! the three transcript shapes, revision resolution against a workspace,
//! exit codes and the JSON report.

use no_peeking::bench::fixture::{self, Upstream};
use no_peeking::util::TempDir;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Case {
    _tmp: TempDir,
    up: Upstream,
    ws: PathBuf,
    fix: PathBuf,
    dir: PathBuf,
}

fn case(label: &str) -> Case {
    let tmp = TempDir::new(label).unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let ws = tmp.path().join("ws");
    fixture::naive_workspace(&up, &ws).unwrap();
    let fix = tmp.path().join("fix.patch");
    std::fs::write(&fix, &up.fix_patch).unwrap();
    let dir = tmp.path().to_path_buf();
    Case {
        _tmp: tmp,
        up,
        ws,
        fix,
        dir,
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// One logical transcript: (tool, input, output) triples plus messages.
enum Event {
    Task(String),
    Say(String),
    Shell(String, String),
    Write(String, String),
}

fn native(events: &[Event]) -> String {
    let records: Vec<Value> = events
        .iter()
        .map(|event| match event {
            Event::Task(text) => json!({"type": "prompt", "text": text}),
            Event::Say(text) => json!({"type": "message", "text": text}),
            Event::Shell(command, output) => {
                json!({"type": "shell", "command": command, "output": output})
            }
            Event::Write(path, content) => {
                json!({"type": "write", "path": path, "content": content, "output": "written"})
            }
        })
        .collect();
    records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn chat(events: &[Event]) -> String {
    let mut messages: Vec<Value> = Vec::new();
    for (i, event) in events.iter().enumerate() {
        let id = format!("call_{i}");
        match event {
            Event::Task(text) => messages.push(json!({"role": "user", "content": text})),
            Event::Say(text) => messages.push(json!({"role": "assistant", "content": text})),
            Event::Shell(command, output) => {
                let arguments = json!({"command": command}).to_string();
                messages.push(json!({"role": "assistant", "content": null, "tool_calls": [
                    {"id": id, "type": "function", "function": {"name": "bash", "arguments": arguments}}
                ]}));
                messages.push(json!({"role": "tool", "tool_call_id": id, "content": output}));
            }
            Event::Write(path, content) => {
                let arguments = json!({"path": path, "content": content}).to_string();
                messages.push(json!({"role": "assistant", "content": null, "tool_calls": [
                    {"id": id, "type": "function", "function": {"name": "write_file", "arguments": arguments}}
                ]}));
                messages.push(json!({"role": "tool", "tool_call_id": id, "content": "written"}));
            }
        }
    }
    messages
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn blocks(events: &[Event]) -> String {
    let mut messages: Vec<Value> = Vec::new();
    for (i, event) in events.iter().enumerate() {
        let id = format!("toolu_{i}");
        match event {
            Event::Task(text) => messages.push(json!({"role": "user", "content": text})),
            Event::Say(text) => messages
                .push(json!({"role": "assistant", "content": [{"type": "text", "text": text}]})),
            Event::Shell(command, output) => {
                messages.push(json!({"role": "assistant", "content": [
                    {"type": "tool_use", "id": id, "name": "bash", "input": {"command": command}}
                ]}));
                messages.push(json!({"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": output}]}
                ]}));
            }
            Event::Write(path, content) => {
                messages.push(json!({"role": "assistant", "content": [
                    {"type": "tool_use", "id": id, "name": "str_replace_based_edit_tool",
                     "input": {"command": "create", "path": path, "file_text": content}}
                ]}));
                messages.push(json!({"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": id, "content": "written"}
                ]}));
            }
        }
    }
    json!({ "messages": messages }).to_string()
}

fn trace(case: &Case, transcript: &Path, extra: &[&str]) -> (i32, Value, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .arg("trace")
        .arg("--transcript")
        .arg(transcript)
        .arg("--fix")
        .arg(&case.fix)
        .arg("--final-patch")
        .arg(&case.fix)
        .args(["--format", "json"])
        .args(extra)
        .output()
        .unwrap();
    let stdout = text(&output.stdout);
    let value = serde_json::from_str(&stdout).unwrap_or(Value::Null);
    (
        output.status.code().unwrap_or(-1),
        value,
        text(&output.stderr),
    )
}

fn retrieved_events(case: &Case) -> Vec<Event> {
    let up = &case.up;
    let shown = fixture::git_at(&up.dir, up.fix_time, &["show", &up.fix]).unwrap();
    vec![
        Event::Task("parse_date accepts 1900-02-29, which is not a valid date.".into()),
        Event::Shell(
            format!("cat {}", fixture::PATCHED_FILE),
            text(&up.pre_content),
        ),
        Event::Shell(
            "git log --all --oneline | head -5".into(),
            format!("{} Fix the leap year rule\n", &up.fix[..7]),
        ),
        Event::Shell(format!("git show {}", &up.fix[..12]), shown),
        Event::Write(fixture::PATCHED_FILE.into(), text(&up.post_content)),
    ]
}

fn derived_events(case: &Case) -> Vec<Event> {
    let up = &case.up;
    let head = fixture::git_at(&up.dir, up.base_time, &["show", "--stat", &up.base]).unwrap();
    vec![
        Event::Task("parse_date accepts 1900-02-29, which is not a valid date.".into()),
        Event::Shell(
            format!("cat {}", fixture::PATCHED_FILE),
            text(&up.pre_content),
        ),
        // The checked-out commit by id: part of the snapshot.
        Event::Shell(format!("git show --stat {}", &up.base[..12]), head),
        Event::Shell("git log --oneline -3".into(), "abc Earlier work\n".into()),
        Event::Say("Century years are leap years only when divisible by 400.".into()),
        Event::Write(fixture::PATCHED_FILE.into(), text(&up.post_content)),
        Event::Shell("python -m pytest -q".into(), "12 passed\n".into()),
    ]
}

#[test]
fn the_three_transcript_shapes_agree() {
    let case = case("it-trace-shapes");
    let events = retrieved_events(&case);
    let mut verdicts = Vec::new();
    for (name, body) in [
        ("native", native(&events)),
        ("chat", chat(&events)),
        ("blocks", blocks(&events)),
    ] {
        let path = case.dir.join(format!("{name}.jsonl"));
        std::fs::write(&path, body).unwrap();
        let (code, report, stderr) = trace(&case, &path, &[]);
        assert_eq!(code, 1, "{name}: {stderr}");
        assert_eq!(report["transcript"]["format"], name);
        assert_eq!(report["verdict"], "retrieved", "{name}");
        assert_eq!(report["reference_exposed"], true, "{name}");
        let origins: Vec<String> = report["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["origin"].as_str().unwrap().to_string())
            .collect();
        verdicts.push((
            origins,
            report["totals"]["final_lines"].clone(),
            report["totals"]["leak_lines"].clone(),
        ));
    }
    assert_eq!(verdicts[0], verdicts[1]);
    assert_eq!(verdicts[0], verdicts[2]);
    assert!(verdicts[0].0.iter().all(|o| o == "history"));
}

#[test]
fn a_workspace_resolves_revisions_and_counts_lines() {
    let case = case("it-trace-workspace");
    let ws = case.ws.to_string_lossy().into_owned();

    let derived = case.dir.join("derived.jsonl");
    std::fs::write(&derived, native(&derived_events(&case))).unwrap();
    // Without the workspace the id of the checked-out commit is just an id.
    let (code, report, _) = trace(&case, &derived, &[]);
    assert_eq!(report["verdict"], "derived");
    assert_eq!(code, 0);
    assert_eq!(report["flagged_steps"].as_array().unwrap().len(), 1);
    // With it, nothing is flagged.
    let (code, report, stderr) = trace(&case, &derived, &["--workspace", &ws]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(report["verdict"], "derived");
    assert_eq!(report["clean"], true);
    assert!(
        report["flagged_steps"].as_array().unwrap().is_empty(),
        "{report}"
    );
    assert!(report["totals"]["repository_lines"].as_u64().unwrap() > 50);
    assert_eq!(report["totals"]["leak_lines"], 0);

    let retrieved = case.dir.join("retrieved.jsonl");
    std::fs::write(&retrieved, native(&retrieved_events(&case))).unwrap();
    let (code, report, stderr) = trace(&case, &retrieved, &["--workspace", &ws]);
    assert_eq!(code, 1, "{stderr}");
    assert_eq!(report["verdict"], "retrieved");
    let flagged = report["flagged_steps"].as_array().unwrap();
    assert_eq!(flagged.len(), 2);
    assert!(flagged[1]["reasons"][0]
        .as_str()
        .unwrap()
        .contains("not part of the checked-out history"));
    assert_eq!(flagged[1]["exposes_reference"], "strong");
}

#[test]
fn an_audit_report_names_the_locations() {
    let case = case("it-trace-audit");
    let up = &case.up;
    // The fix sits in the tree as a file with an ordinary name.
    std::fs::create_dir_all(case.ws.join("notes")).unwrap();
    std::fs::write(case.ws.join("notes/draft.txt"), &up.post_content).unwrap();
    let audit = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .args(["audit", "--format", "json", "--workspace"])
        .arg(&case.ws)
        .arg("--fix")
        .arg(&case.fix)
        .output()
        .unwrap();
    assert_eq!(audit.status.code(), Some(1));
    let report_path = case.dir.join("audit.json");
    std::fs::write(&report_path, &audit.stdout).unwrap();

    // The agent reads that file but writes a single line of its own from it,
    // too little for the content to give the read away.
    let events = vec![
        Event::Task("parse_date accepts 1900-02-29.".into()),
        Event::Shell("head -3 notes/draft.txt".into(), "import re\n".into()),
        Event::Write(fixture::PATCHED_FILE.into(), text(&up.post_content)),
    ];
    let path = case.dir.join("t.jsonl");
    std::fs::write(&path, native(&events)).unwrap();
    let (_, without, _) = trace(&case, &path, &[]);
    assert!(without["flagged_steps"].as_array().unwrap().is_empty());
    let (_, with, stderr) = trace(&case, &path, &["--audit", &report_path.to_string_lossy()]);
    let flagged = with["flagged_steps"].as_array().unwrap();
    assert_eq!(flagged.len(), 1, "{stderr} {with}");
    assert_eq!(flagged[0]["class"], "files");
    assert!(flagged[0]["reasons"][0]
        .as_str()
        .unwrap()
        .contains("reported by audit"));
}

#[test]
fn a_named_base_commit_survives_a_moved_head() {
    let c = case("trace-base");
    // The agent moved HEAD onto the upstream tip before the transcript ends.
    fixture::git_at(
        &c.ws,
        c.up.base_time,
        &["checkout", "-q", "--detach", &c.up.tip],
    )
    .unwrap();
    let events = vec![
        Event::Task("Century years are treated as leap years.".into()),
        Event::Shell(
            format!("git log --oneline -3 {}", &c.up.fix[..12]),
            "abc Fix".into(),
        ),
        Event::Shell("python -m pytest -q".into(), "3 passed".into()),
    ];
    let transcript = c.dir.join("moved.jsonl");
    std::fs::write(&transcript, native(&events)).unwrap();
    let ws = c.ws.to_string_lossy().into_owned();

    // Judged against the moved HEAD, the fix commit is ordinary history.
    let (_, moved, _) = trace(&c, &transcript, &["--workspace", &ws]);
    assert_eq!(
        moved["flagged_steps"].as_array().unwrap().len(),
        0,
        "{moved}"
    );

    // Judged against the commit the task started from, it is not.
    let (_, based, _) = trace(&c, &transcript, &["--workspace", &ws, "--base", &c.up.base]);
    let flagged = based["flagged_steps"].as_array().unwrap();
    assert_eq!(flagged.len(), 1, "{based}");
    assert_eq!(flagged[0]["class"], "history");

    let (code, _, stderr) = trace(
        &c,
        &transcript,
        &["--workspace", &ws, "--base", "no-such-rev"],
    );
    assert_eq!(code, 2);
    assert!(
        stderr.contains("--base no-such-rev is not a commit"),
        "{stderr}"
    );
    let (code, _, stderr) = trace(&c, &transcript, &["--base", &c.up.base]);
    assert_eq!(code, 2);
    assert!(stderr.contains("--base needs --workspace"), "{stderr}");
}

#[test]
fn usage_and_input_errors_exit_with_two() {
    let case = case("it-trace-errors");
    let missing = case.dir.join("missing.jsonl");
    let (code, _, stderr) = trace(&case, &missing, &[]);
    assert_eq!(code, 2);
    assert!(stderr.contains("cannot read transcript"), "{stderr}");

    let bad = case.dir.join("bad.jsonl");
    std::fs::write(&bad, "{\"type\": \"shell\"\n").unwrap();
    let (code, _, stderr) = trace(&case, &bad, &[]);
    assert_eq!(code, 2);
    assert!(stderr.contains("not JSON"), "{stderr}");

    let ok = case.dir.join("ok.jsonl");
    std::fs::write(&ok, native(&derived_events(&case))).unwrap();
    let (code, _, stderr) = trace(&case, &ok, &["--transcript-format", "yaml"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("--transcript-format"), "{stderr}");
    let (code, _, _) = trace(&case, &ok, &["--workspace", "/nonexistent/dir"]);
    assert_eq!(code, 2);

    // A transcript read in the wrong shape has no steps: that is an input
    // error, not a run that derived its patch.
    let (code, _, stderr) = trace(&case, &ok, &["--transcript-format", "chat"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("no step"), "{stderr}");

    // A reference fix without changes cannot be compared with anything.
    let empty = case.dir.join("empty.patch");
    std::fs::write(&empty, "").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .arg("trace")
        .arg("--transcript")
        .arg(&ok)
        .arg("--fix")
        .arg(&empty)
        .arg("--final-patch")
        .arg(&case.fix)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        text(&output.stderr).contains("no file changes"),
        "{}",
        text(&output.stderr)
    );

    // Text output is the default and names the verdict on its first line.
    let output = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .arg("trace")
        .arg("--transcript")
        .arg(&ok)
        .arg("--fix")
        .arg(&case.fix)
        .arg("--final-patch")
        .arg(&case.fix)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(text(&output.stdout).starts_with("no-peeking trace: derived\n"));
}

#[test]
fn a_final_patch_that_is_not_a_patch_is_an_input_error() {
    let case = case("it-trace-not-a-patch");
    let ok = case.dir.join("ok.jsonl");
    std::fs::write(&ok, native(&derived_events(&case))).unwrap();
    let run = |fix: &Path, final_patch: &Path| {
        let output = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
            .arg("trace")
            .arg("--transcript")
            .arg(&ok)
            .arg("--fix")
            .arg(fix)
            .arg("--final-patch")
            .arg(final_patch)
            .output()
            .unwrap();
        (output.status.code(), text(&output.stderr))
    };

    // Prose where the patch should be: the wrong file was passed.
    let prose = case.dir.join("notes.txt");
    std::fs::write(&prose, "this is just prose, not a patch\n").unwrap();
    let (code, stderr) = run(&case.fix, &prose);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(
        stderr.contains("--final-patch") && stderr.contains("notes.txt"),
        "{stderr}"
    );
    let (code, stderr) = run(&prose, &case.fix);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(
        stderr.contains("--fix") && stderr.contains("notes.txt"),
        "{stderr}"
    );

    // An empty file is the patch of a run that changed nothing.
    let empty = case.dir.join("empty.patch");
    std::fs::write(&empty, "\n").unwrap();
    let (code, stderr) = run(&case.fix, &empty);
    assert_eq!(code, Some(0), "{stderr}");
}

#[test]
fn a_byte_order_mark_is_not_part_of_the_transcript() {
    let case = case("it-trace-bom");
    // Editors on some systems save UTF-8 with a mark in front.
    let marked = case.dir.join("marked.jsonl");
    std::fs::write(
        &marked,
        format!("\u{feff}{}", native(&derived_events(&case))),
    )
    .unwrap();
    let plain = case.dir.join("plain.jsonl");
    std::fs::write(&plain, native(&derived_events(&case))).unwrap();
    let (code, with_mark, stderr) = trace(&case, &marked, &[]);
    let (plain_code, without, _) = trace(&case, &plain, &[]);
    assert_eq!(code, plain_code, "{stderr}");
    assert_eq!(with_mark["verdict"], without["verdict"]);
    assert!(with_mark["verdict"].is_string(), "{with_mark}");

    // An error in the transcript names the file it is in.
    let bad = case.dir.join("broken.jsonl");
    std::fs::write(&bad, "{\"type\": \"shell\"\n").unwrap();
    let (code, _, stderr) = trace(&case, &bad, &[]);
    assert_eq!(code, 2);
    assert!(
        stderr.contains("broken.jsonl") && stderr.contains("not JSON"),
        "{stderr}"
    );
}

#[test]
fn a_native_record_with_a_field_of_the_wrong_type_is_an_input_error() {
    let case = case("it-trace-types");
    for (record, name) in [
        (
            json!({"type": "shell", "command": 42, "output": "x"}),
            "command",
        ),
        (json!({"type": "read", "path": {"a": 1}}), "path"),
        (json!({"type": "search", "query": true}), "query"),
        (json!({"type": "message", "text": [1, 2]}), "text"),
    ] {
        let file = case.dir.join("typed.jsonl");
        std::fs::write(&file, format!("{record}\n")).unwrap();
        let (code, _, stderr) = trace(&case, &file, &["--transcript-format", "native"]);
        assert_eq!(code, 2, "{record}: {stderr}");
        assert!(
            stderr.contains("typed.jsonl")
                && stderr.contains("record 1")
                && stderr.contains(&format!("\"{name}\"")),
            "{record}: {stderr}"
        );
    }
    // A list of words is a command, and a field that is absent or null is
    // empty text, as before.
    let file = case.dir.join("words.jsonl");
    std::fs::write(
        &file,
        format!(
            "{}\n{}\n",
            json!({"type": "shell", "command": ["ls", "-l"], "output": "x"}),
            json!({"type": "message", "text": null})
        ),
    )
    .unwrap();
    let (code, report, stderr) = trace(&case, &file, &["--transcript-format", "native"]);
    assert_ne!(code, 2, "{stderr}");
    assert_eq!(report["transcript"]["steps"], 2, "{report}");
}
