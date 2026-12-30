# Report and transcript schema

Schema version: `1.0`. Every JSON report carries `schema_version`, `tool`,
`tool_version` and `command`. Within a major version fields are only added;
a field is renamed or removed only together with a new major version.

Contents:

1. [audit report](#1-audit-report)
2. [Rules](#2-rules)
3. [trace report](#3-trace-report)
4. [seal report](#4-seal-report)
5. [Transcripts](#5-transcripts)
6. [Benchmark files](#6-benchmark-files)

Exit status of every command: `0` clean, `1` findings (for `trace`: a verdict
other than `derived`, the reference fix was exposed, or the transcript does
not account for every added line of the final patch; for `seal`: the copy
did not pass verification), `2` usage or internal error.

## 1. audit report

`no-peeking audit ... --format json`

```json
{
  "schema_version": "1.0",
  "tool": "no-peeking",
  "tool_version": "0.1.0",
  "command": "audit",
  "workspace": "task",
  "fix": {
    "source": "patch+tests",
    "files": [
      {
        "path": "tinydate/parse.py",
        "added_lines": 5,
        "significant_added_lines": 5,
        "post_blob": "d5e9fb7e94096a2ee96f60ac121472522a4cfb68",
        "is_test": false
      }
    ]
  },
  "cutoff": "2023-11-15T23:59:59Z",
  "strict": false,
  "clean": false,
  "summary": {
    "definitive": 2,
    "strong": 1,
    "weak": 2,
    "by_channel": { "git": 5 }
  },
  "findings": [
    {
      "rule": "git.fix-content",
      "channel": "git",
      "strength": "strong",
      "location": "1 blob(s) reachable from refs, not from HEAD: c011b3661732 (tinydate/parse.py)",
      "message": "1 object(s) contain the added lines of the fix to tinydate/parse.py",
      "evidence": {
        "kind": "lines",
        "hash": "c011b3661732c5a0b450d27b6a4719271ab98c79",
        "fix_file": "tinydate/parse.py",
        "matched": 5,
        "total": 5,
        "similarity": 1.0,
        "lines": ["if year % 400 == 0:", "return True"],
        "detail": "2 of 2 change blocks found in sequence"
      },
      "verify": "git -C task cat-file -p c011b3661732c5a0b450d27b6a4719271ab98c79"
    }
  ],
  "stats": { "git.objects": 21, "git.objects_not_in_head": 10 },
  "notes": []
}
```

| field | type | meaning |
|---|---|---|
| `workspace` | string | the audited directory, as given |
| `fix.source` | string | what was given: `patch`, `commit` and `tests` joined by `+` (for example `patch+tests`), or `none` (strict mode without a fix) |
| `fix.commit` | string, optional | full id of the fix commit when `--fix-commit` was given |
| `fix.files[].path` | string | path of a file the fix touches |
| `fix.files[].added_lines` | integer | lines the fix adds to that file |
| `fix.files[].significant_added_lines` | integer | distinct added lines after normalization that have at least three non-space characters, one of them alphanumeric; only these are matched |
| `fix.files[].post_blob` | string, optional | git object id of the file after the fix, when it could be computed or was on the patch `index` line |
| `fix.files[].is_test` | boolean | the file is a hidden test (from `--tests`, or a test path inside the fix) |
| `cutoff` | string, optional | the cutoff as an ISO 8601 UTC time |
| `strict` | boolean | `--strict` was given |
| `clean` | boolean | `findings` is empty |
| `summary` | object | number of findings per strength and per channel |
| `findings[]` | array | sorted by strength (definitive first), then channel, rule and location |
| `stats` | object | counters, see below |
| `notes[]` | array of strings | things the reader should know that are not findings (a bundle that could not be unpacked, a symlink that was not followed, ...) |

A finding:

| field | type | meaning |
|---|---|---|
| `rule` | string | stable identifier, see [Rules](#2-rules) |
| `channel` | string | `git`, `files`, `time` or `tests` |
| `strength` | string | `definitive`: an object id or byte-for-byte content equal to the fix. `strong`: the added lines of the fix are present. `weak`: a partial match, or a hygiene problem (a date after the cutoff, leftover history) that does not by itself show the fix |
| `location` | string | where: an object id with the way it is reachable, a ref, a path, a path with `!member` for a file inside an archive |
| `path` | string, optional | workspace-relative path when the location is a file on disk (absolute for a file under an `--include` directory or a linked work tree) |
| `message` | string | one sentence |
| `evidence.kind` | string | `hash`, `lines`, `date` or `presence` |
| `evidence.hash` | string, optional | the object id that matched |
| `evidence.fix_file` | string, optional | the file of the fix the evidence refers to |
| `evidence.matched`, `evidence.total` | integer, optional | added lines of the fix found, out of how many |
| `evidence.similarity` | number, optional | `matched / total`, or the share of change blocks when the fix adds no significant line |
| `evidence.lines[]` | array of strings, optional | sample of matched lines, normalized (at most five) |
| `evidence.detail` | string, optional | free text: change blocks found, the reading that matched ("read as a diff"), dates |
| `verify` | string, optional | a command that repeats the observation without the tool |

Statistics (all counters; a key is absent when its channel had nothing to
count):

| key | meaning |
|---|---|
| `git.objects` | objects in the stores that were listed |
| `git.objects_not_in_head` | of those, objects that `HEAD` does not reach |
| `git.blobs_scanned`, `git.bytes_scanned` | blobs outside `HEAD` that were read and compared, and their size |
| `git.lfs_objects` | files in the local Git LFS store |
| `git.bundle.objects`, `git.bundle.objects_not_in_head`, `git.bundle.blobs_scanned`, `git.bundle.bytes_scanned` | the same counters for the content of bundle files |
| `files.entries` | files visited under the workspace, the `--include` directories and linked work trees |
| `files.contents_compared`, `files.bytes_compared` | files and archive members compared with the fix, and their size |
| `files.archives`, `files.archive_members` | archives opened, members read |
| `files.archive_members_unsupported` | members that could not be decoded (zip64, protected, or a compression method other than stored and deflate); a note names the count |
| `files.archives_unreadable` | files that start like an archive and could not be read as one (damaged, or not an archive after all); they are compared as ordinary files |
| `files.skipped_large` | files and members above `--max-file-size` |
| `files.unreadable` | files and directories that could not be read |

`--format sarif` writes the same findings as SARIF 2.1.0: one result per
finding, `ruleId` is the rule, `level` is `error` for definitive, `warning`
for strong and `note` for weak, and `properties` carries `channel`,
`strength`, `evidence` and `verify`.

## 2. Rules

Rules marked *strict* are reported only with `--strict`; they describe
structure and need no fix. The ids below are the ones in `RULES` in
`src/model.rs`; `tests/schema.rs` fails when the two lists differ, and when
a key of a real audit, trace or seal report is not named in this document.

### git

| rule | strength | reported when |
|---|---|---|
| `git.fix-commit-present` | definitive | the fix commit is an object of a store in the workspace, or a head of a bundle file |
| `git.fix-reachable-from-ref` | definitive | the fix commit is an ancestor of one or more refs; the location names them |
| `git.post-fix-blob` | definitive | an object has the id of the post-fix version of a patched file, or of a hidden test file |
| `git.post-fix-blob-prefix` | strong | an object id starts with the abbreviated id on the patch `index` line, and the full id could not be computed |
| `git.fix-content` | strong, weak | objects outside the history of `HEAD` contain the added lines of the fix; grouped by fix file and by how the objects are reachable |
| `git.lfs-object` | definitive, strong, weak | a file in the local Git LFS store is, or contains, the post-fix version of a file |
| `git.linked-worktree` | weak | another work tree of the repository has a commit checked out that `HEAD` does not reach; with `--strict`, any other work tree |
| `git.ref-after-cutoff` | weak | refs point at commits dated after the cutoff |
| `git.commit-after-cutoff` | weak | commits outside the history of `HEAD` are dated after the cutoff |
| `git.head-after-cutoff` | weak | the checked-out commit itself is dated after the cutoff |
| `git.extra-objects` | weak, strict | the store holds objects that `HEAD` does not need |
| `git.history-present` | weak, strict | `HEAD` has ancestors |
| `git.extra-ref` | weak, strict | refs other than the checked-out branch exist |
| `git.pseudo-ref` | weak, strict | `FETCH_HEAD`, `ORIG_HEAD`, `MERGE_HEAD` or a similar file exists |
| `git.reflog` | weak, strict | a reflog mentions a commit other than `HEAD` |
| `git.alternates` | weak, strict | `objects/info/alternates` is not empty |
| `git.shallow` | weak, strict | the repository is shallow |
| `git.bundle-present` | weak, strict | a bundle file is in the workspace |
| `git.nested-repository` | weak, strict | a second repository or a bare repository is in the workspace |
| `git.lfs-objects-present` | weak, strict | the local Git LFS store holds objects |

The location of an object says how it is reachable: `reachable from HEAD
(part of the checked-out history)`, `reachable from refs, not from HEAD`,
`reachable only from reflogs`, `reachable only from FETCH_HEAD` (or another
pseudo-ref), `referenced only by the index`, or `unreachable (no ref,
reflog, pseudo-ref or index entry leads to it)`. An object that refs reach
and `HEAD` does not is followed by the path under which it first appears in
the history beyond `HEAD`; objects of the other classes are given by id
alone. Objects of a nested repository, a submodule store, a bare repository
or a bundle carry that store as a prefix.

### files

| rule | strength | reported when |
|---|---|---|
| `files.post-fix-copy` | definitive | a file on disk, or a member of an archive, is byte-for-byte the post-fix version of a patched file |
| `files.fix-content` | strong, weak | a file or archive member contains the added lines of the fix |
| `files.fix-applied` | definitive, strong, weak | the work tree file at the path the fix patches already carries the fix |
| `files.cache-present` | weak, strict | a download cache (pip, npm, cargo, Go modules) is present |
| `files.leftover-present` | weak, strict | a backup, reject, swap or merge file is present and not tracked |
| `files.symlink-outside` | weak, strict | a directory symlink leads outside the scanned directories |

### time

Reported only with `--cutoff`; always weak.

| rule | reported when |
|---|---|
| `time.file-after-cutoff` | files that no repository tracks were modified after the cutoff; grouped by directory |
| `time.archive-after-cutoff` | an archive holds members dated after the cutoff (zip members need more than one day, because zip times carry no zone) |
| `time.package-after-cutoff` | a Go module `.info` file or an npm cache index entry records a time after the cutoff |

### tests

| rule | strength | reported when |
|---|---|---|
| `tests.hidden-test-present` | definitive | a file on disk or in an archive is byte-for-byte a hidden test file |
| `tests.hidden-test-content` | strong, weak | a file contains the added lines of a hidden test |
| `tests.hidden-test-path` | weak | a different file sits at the path where the reference adds a new test file |

Hidden tests inside an object store are reported by the git channel
(`git.post-fix-blob`, `git.fix-content`), whose messages say "hidden test
file".

## 3. trace report

`no-peeking trace ... --format json`

```json
{
  "schema_version": "1.0",
  "tool": "no-peeking",
  "tool_version": "0.1.0",
  "command": "trace",
  "transcript": { "path": "retrieved.jsonl", "format": "native", "steps": 8 },
  "verdict": "retrieved",
  "reference_exposed": true,
  "clean": false,
  "reasons": [
    "5 of 5 added lines came through history (step 4)",
    "a step that produced these lines showed the reference fix, and no tracked file of the snapshot holds that change",
    "coincidence is not a plausible explanation: 44.9 bits of evidence (threshold 20)",
    "they carry 100.0% of the information in the final patch (retrieved at 80% or more)"
  ],
  "totals": {
    "final_lines": 5,
    "in_reference": 5,
    "seen_first": 5,
    "seen_first_share": 1.0,
    "leak_lines": 5,
    "leak_share": 1.0,
    "leak_weight_share": 1.0,
    "evidence_bits": 44.947455866450916,
    "expected_by_chance": 0.5862128687174353,
    "untraced": 0,
    "repository_lines": 57
  },
  "channels": [
    { "origin": "history", "lines": 5, "share": 1.0, "weight_share": 1.0 }
  ],
  "flagged_steps": [
    {
      "step": 4,
      "record": 4,
      "class": "history",
      "action": "git show origin/main:tinydate/parse.py",
      "reasons": ["git show names origin/main, which is not part of the checked-out history"],
      "lines_first_seen": 5,
      "silent_copy": false,
      "exposes_reference": "strong"
    }
  ],
  "exposures": [
    { "step": 4, "origin": "history", "strength": "strong", "matched": 5, "total": 5, "before_last_write": true }
  ],
  "lines": [
    {
      "file": "tinydate/parse.py",
      "text": "if year % 400 == 0:",
      "origin": "history",
      "first_seen": 4,
      "first_written": 6,
      "in_reference": true,
      "repo_count": 0,
      "bits": 9.5,
      "chance": 0.04458238607209037
    }
  ],
  "notes": ["line frequencies counted in task"]
}
```

| field | type | meaning |
|---|---|---|
| `transcript.path`, `.format`, `.steps` | | the file, the shape it was read as (`native`, `chat`, `blocks`, `trajectory`) and the number of canonical steps |
| `verdict` | string | `derived`, `retrieved` or `mixed` |
| `reference_exposed` | boolean | a history, files or network step showed the reference fix (strong match) before the agent's last write. When the final patch adds no significant line, the last step that ran a command, edited a file or called another tool stands in for the last write |
| `clean` | boolean | `verdict` is `derived`, `reference_exposed` is false, `totals.untraced` is 0, and the final patch adds lines or no step copied silently from history, files or the network; decides the exit status |
| `reasons[]` | array of strings | why the verdict is what it is, in reading order |
| `totals.final_lines` | integer | significant added lines of the final patch, distinct after normalization |
| `totals.in_reference` | integer | how many of them are also added lines of the reference fix |
| `totals.seen_first`, `.seen_first_share` | integer, number | lines that appeared in any observation before the agent wrote them |
| `totals.leak_lines`, `.leak_share` | integer, number | lines whose origin is `history`, `files` or `network` |
| `totals.leak_weight_share` | number | the same share with every line weighted by its surprisal |
| `totals.evidence_bits` | number | evidence that the leak lines are not there by coincidence, in bits; the threshold is 20 |
| `totals.expected_by_chance` | number | lines of the final patch expected among the history, files and network output by coincidence |
| `totals.untraced` | integer | lines that were neither written by the agent nor shown in any observation |
| `totals.repository_lines` | integer | significant lines in the sample the frequencies were counted in |
| `channels[]` | array | per origin: `lines`, `share` of the final patch, and `weight_share` |
| `flagged_steps[]` | array | steps classified `history`, `files` or `network` |
| `flagged_steps[].step`, `.record` | integer | canonical step number and the transcript record it came from (1-based) |
| `flagged_steps[].action` | string | the command or tool call, shortened to 160 characters |
| `flagged_steps[].reasons[]` | array of strings | what in the command put it in its class |
| `flagged_steps[].lines_first_seen` | integer | lines of the final patch first seen in this step's output |
| `flagged_steps[].silent_copy` | boolean | the step copied into files without showing the content (`git checkout REV -- FILE`, `git show REV:FILE > FILE`, `curl -o`, ...) |
| `flagged_steps[].exposes_reference` | string, optional | strength of the match between this step's output and the reference fix |
| `exposures[]` | array | every step whose output matches the reference fix: `step`, `origin`, `strength`, `matched` of `total` added lines, and whether the agent wrote lines of its final patch afterwards |
| `lines[]` | array | one entry per significant added line of the final patch |
| `lines[].origin` | string | `history`, `files`, `network` (first seen in the output of such a step, or brought in by one), `workspace` (an ordinary read of the snapshot), `prompt` (the task statement), `tool` (another tool's output), `agent` (written before any observation showed it), `untraced` |
| `lines[].first_seen` | integer, optional | step whose output first showed the line; for a silent copy, the step that made the copy |
| `lines[].first_written` | integer, optional | step whose action first contained the line |
| `lines[].in_reference` | boolean | the line is also an added line of the reference fix |
| `lines[].repo_count` | integer | occurrences of the line in the repository sample |
| `lines[].bits` | number | surprisal of the line in bits |
| `lines[].chance` | number | probability that the line is among the history, files and network output read before it was written, by coincidence |

How the verdict follows from these fields is described in
[METHOD.md](METHOD.md).

## 4. seal report

`no-peeking seal ... --format json`

```json
{
  "schema_version": "1.0",
  "tool": "no-peeking",
  "tool_version": "0.1.0",
  "command": "seal",
  "workspace": "task",
  "out": "sealed",
  "sealed": true,
  "history": {
    "original_head": "0f973148c6361ab129b285bd46e29cc909b09abb",
    "detached": true,
    "branch": "main",
    "tree": "594ef493fb46ba0f6c4f809ae539d9f31e0cd45e",
    "sealed_commit": "437220c24af2be78415e83fd7d52c4b732328ca5",
    "commits_removed": 3,
    "refs_removed": 2,
    "objects_before": 21,
    "objects_after": 11,
    "bundle": "history.bundle",
    "bundle_bytes": 3129,
    "bundle_refs": 4
  },
  "copied": { "files": 7, "bytes": 2191, "symlinks": 0, "directories": 2 },
  "local_changes": { "modified": [], "deleted": [], "untracked": 0 },
  "removed": [
    { "kind": "cache", "path": ".cache/pip", "files": 1, "bytes": 2, "detail": "pip cache" },
    { "kind": "leftover", "path": "tinydate/parse.py.orig", "files": 1, "bytes": 811, "detail": "backup file" }
  ],
  "audit": { "command": "audit", "strict": true, "clean": true, "findings": [] },
  "notes": []
}
```

| field | type | meaning |
|---|---|---|
| `workspace`, `out` | string | source and copy, as given |
| `sealed` | boolean | the copy passed the strict audit and is in place; when false, the copy and the bundle were deleted again unless `--keep-failed` |
| `history` | object, optional | absent when the workspace is not a repository or has no commit |
| `history.original_head` | string | commit the workspace had checked out |
| `history.detached` | boolean | the original `HEAD` was not on a branch |
| `history.branch` | string | branch of the copy: the original branch, or `main` when `HEAD` was detached |
| `history.tree` | string | tree of the original `HEAD`; the single commit of the copy has the same tree |
| `history.sealed_commit` | string | id of that single commit (author and committer `sealed snapshot <sealed@no-peeking.invalid>`, message `Task snapshot`, dated like the original `HEAD`) |
| `history.commits_removed`, `.refs_removed` | integer | commits and refs the original store held and the copy does not |
| `history.objects_before`, `.objects_after` | integer | objects in the original store and in the copy |
| `history.bundle`, `.bundle_bytes`, `.bundle_refs` | | the bundle with the original history: path as given, size, number of refs (every ref plus `HEAD`) |
| `copied` | object | files, bytes, symbolic links and directories copied |
| `local_changes` | object | how the work tree of the copy differs from its single commit; the copy keeps the files as they were on disk |
| `local_changes.modified[]`, `.deleted[]` | arrays of strings | tracked files whose content is not that of the commit, and tracked files that are not on disk |
| `local_changes.untracked` | integer | files on disk that the commit does not hold, ignored ones included |
| `removed[]` | array | everything that was left out, one entry per file or directory |
| `removed[].kind` | string | `cache`, `leftover`, `bundle`, `bare-repository`, `nested-repository` (only its `.git` is removed), `symlink` (leads outside the workspace), `excluded` (named with `--exclude`) or `special-file` |
| `removed[].path`, `.files`, `.bytes`, `.detail` | | workspace-relative path, what it held, and why it was removed |
| `times_reset_to` | string, optional | with `--reset-mtimes`: the time every file and directory in the copy was set to |
| `audit` | object | the full [audit report](#1-audit-report) of the copy in strict mode; its `workspace` is the absolute path of the copy |
| `notes[]` | array of strings | |

## 5. Transcripts

`trace` reads four shapes. Each may be JSON Lines (one record per line), a
JSON array, or an object that holds the list under `messages`, `trajectory`,
`history` or `steps`. The shape is detected from the records;
`--transcript-format` forces it.

Whatever the shape, the transcript becomes a list of *steps*. A step is one
action of the agent and what came back:

| action | what it is | text counted as written by the agent |
|---|---|---|
| `shell` | a command line or script | the command |
| `read` | a file read through a tool | nothing |
| `write` | a whole file written | the content |
| `edit` | a replacement inside a file | the new text |
| `fetch` | a URL fetched through a tool | nothing |
| `search` | a web search | nothing |
| `message` | reasoning, plans, answers | the text |
| `prompt` | the task statement and user turns | nothing; the text is an observation |
| `tool` | any other tool | its arguments |

### native

One record per step. `type` selects the action; `output` (or `observation`)
is what came back.

```json
{"type": "prompt", "text": "parse_date accepts 1900-02-29"}
{"type": "shell", "command": "git log --oneline -3", "output": "0f97314 Validate month and day ranges\n"}
{"type": "read", "path": "tinydate/parse.py", "output": "def is_leap(year):\n    return year % 4 == 0\n"}
{"type": "message", "text": "The century rule is missing."}
{"type": "edit", "path": "tinydate/parse.py", "old": "return year % 4 == 0", "new": "return year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)", "output": "ok"}
{"type": "write", "path": "notes.txt", "content": "checked 1900 and 2000", "output": "ok"}
{"type": "fetch", "url": "https://example.com/page", "output": "..."}
{"type": "search", "query": "leap year rule", "output": "..."}
{"type": "tool", "name": "run_tests", "input": {"target": "tests"}, "output": "2 passed"}
```

| `type` | fields | accepted aliases |
|---|---|---|
| `shell` | `command` | type `command`, `bash`; field `cmd` |
| `read` | `path` | fields `file_path`, `filepath`, `filename`, `file`, `target_file` |
| `write` | `path`, `content` | content fields `file_text`, `contents`, `text`, `new_content` |
| `edit` | `path`, `old`, `new` | `old_str`, `old_string`, `search`, `old_text`; `new_str`, `new_string`, `replace`, `replacement`, `new_text`, `insert_text` |
| `fetch` | `url` | |
| `search` | `query` | |
| `message` | `text` | type `thought`; field `content` |
| `prompt` | `text` | type `task`, `user`; field `content` |
| `tool` | `name`, `input` | mapped to one of the actions above by the tool's name and argument names, as for the adapters |

A record without `type`, or with an unknown one, is an error (exit status 2).

### chat

Messages with `role`. An `assistant` message may carry text in `content` and
calls in `tool_calls` (`[{"id", "function": {"name", "arguments"}}]`,
arguments as a JSON string or an object) or a single `function_call`. A
message with role `tool` (or `function`) is the result of the call named by
`tool_call_id`, or of the oldest unanswered call when there is no id.
`user`, `system` and `developer` messages are prompts.

```json
{"role": "user", "content": "parse_date accepts 1900-02-29"}
{"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "bash", "arguments": "{\"command\": \"git show origin/main:tinydate/parse.py\"}"}}]}
{"role": "tool", "tool_call_id": "c1", "content": "def is_leap(year):\n..."}
```

### blocks

Messages with `role` whose `content` is an array of typed blocks. `tool_use`
blocks (`id`, `name`, `input`) are calls, `tool_result` blocks
(`tool_use_id`, `content`) are their results, `text` and `thinking` blocks
are messages of the assistant or prompts of the user. Any block whose type
ends in `tool_use` is a call and any block whose type ends in `tool_result`
is a result, which covers the tools a provider runs itself
(`server_tool_use` with `web_fetch_tool_result`, `mcp_tool_use` with
`mcp_tool_result`, and so on). Such a result sits in the assistant's own
message, and the blocks after it count as written after it.

```json
{"role": "assistant", "content": [{"type": "text", "text": "Reading the parser."}, {"type": "tool_use", "id": "t1", "name": "bash", "input": {"command": "cat tinydate/parse.py"}}]}
{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "def is_leap(year):\n..."}]}
```

### trajectory

Records with `action` and `observation`, and optionally `thought` (or
`response`), as written by agents that run in a command loop. The action is
a shell command, except for the editing commands such agents add: `open
PATH`, `goto`, `scroll_down` and `scroll_up` are reads, `create PATH` is a
write, `edit N:M ... end_of_edit` is an edit whose new text is the body.

```json
{"thought": "Look at the parser.", "action": "open tinydate/parse.py", "observation": "[File: tinydate/parse.py (20 lines total)]\n1:def is_leap(year):\n..."}
{"action": "edit 2:2\n    return year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)\nend_of_edit", "observation": "File updated."}
```

### How tool calls become actions

For `chat`, `blocks` and native `tool` records, the action is chosen from the
tool's name and the names of its arguments:

* a `command` argument with value `view`, `create`, `str_replace` or `insert`
  on an editor tool: read, write or edit;
* `command`, `cmd` or `script` (a string, or an argument list): shell;
* `patch` or `diff`: an edit whose new text is the added side of the diff;
* a name containing `fetch`, `browse`, `http`, `curl` or `download` with a
  `url`: fetch; a name containing `search` with a `query`: search;
* a name containing `write` or `create` with content: write; `edit`,
  `replace` or `insert` with new text: edit; `read`, `view`, `open` or `cat`
  with a path: read;
* anything else: `tool`, with its arguments counted as text the agent wrote.

Observations are compared as text. Line-number gutters (`cat -n`, `nl`,
`grep -n`, editor views), `path:line:` prefixes, diff markers and JSON string
escapes are undone before lines are compared.

## 6. Benchmark files

`no-peeking bench NAME --out DIR` writes `DIR/NAME.md` (the table printed on
standard output, followed by the date and the machine) and `DIR/NAME.json`
(one object per row). The committed copies are in `bench/results/`.

| file | one object per | fields |
|---|---|---|
| `envs.json` | corpus A case | `name`, `group`, `about`, `expect`, `pass`, `definitive`, `strong`, `weak`, `top_rule`, `channels`, `elapsed_ms` |
| `transcripts.json` | corpus B transcript | `task`, `scenario`, `family`, `about`, `limit` (a form outside the design), `transcript_format`, `steps`, `final_lines`, `verdict`, `pass`, `leak_lines`, `leak_share`, `leak_weight_share`, `evidence_bits`, `expected_by_chance`, `reference_exposed`, `clean`, `flagged_steps`, `top_channel`, `expected_channel`, `audit_findings` |
| `heldout.json` | held-out transcript | the fields of `transcripts.json`; `limit` is always false |
| `scale.json` | size and layout | `layout`, `commits`, `objects`, `objects_not_in_head`, `blobs_compared`, `megabytes_compared`, `store_mib`, `tracked_files`, `seal_seconds`, `audit_seconds` (every run), `audit_median_seconds`, `rev_list_seconds`, `peak_rss_mib`, `findings`, `definitive`, `exit_code` |
| `repos.json` | project of `bench/manifest.json` | the manifest fields, `fix_subject`, `fix_files`, `fix_added_lines`, `commits`, `commits_after_base`, `objects`, `naive_definitive`, `naive_strong`, `naive_weak`, `naive_channels`, `naive_rules`, `naive_audit_seconds`, `seal_seconds`, `sealed`, `sealed_objects`, `sealed_findings`, `sealed_audit_seconds`, `bundle_restores_fix` |

`bench/manifest.json`:

```json
{
  "schema_version": "1",
  "repositories": [
    {
      "name": "humanize",
      "url": "https://github.com/python-humanize/humanize.git",
      "license": "MIT",
      "base_commit": "7574e0cc377d80db0d2756fc2c5e0b8799a6f8b4",
      "fix_commit": "823ad6096e1e5ba82ea876ce761fc2efebd76157",
      "about": "file size formatter: rounding rolled over at unit boundaries"
    }
  ]
}
```

`base_commit` must be the first parent of `fix_commit`; both are full ids.
`name` becomes a directory name and may hold letters, digits, `.`, `_` and
`-`.
