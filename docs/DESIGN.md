# Design notes

This file records the engineering decisions behind no-peeking and the reasons
for them. Where a decision was the conservative one of several, that is said;
the last section collects those. Formulas of the transcript analysis are in
[METHOD.md](METHOD.md), report fields and rule names in
[SCHEMA.md](SCHEMA.md).

Contents: scope and stack; line normalization; the fix signature; reading the
object store; files on disk; dates; hidden tests; strict mode; exit codes;
trace; seal; repository shapes; evaluation validity; conservative choices;
known limits.

## Scope and stack

* **Rust, one binary, git on PATH.** The tool is meant to be copied into a
  task image. The only runtime requirement is the `git` executable, which
  every task image that has a repository already carries.
* **Dependencies:** `serde` and `serde_json` for reports and transcripts,
  `flate2` for the deflate and gzip streams inside package archives.
  Test-only: `proptest`. Argument parsing, date handling, the directory
  walker, the zip and tar readers and temporary directories are written in
  the crate; each is small, and the alternative was five more dependencies
  in a tool whose job is to be trusted inside someone else's image.
* **No git library.** Object stores come in many shapes (loose objects, packs,
  multi-pack indexes, alternates, SHA-256 repositories, partial clones). git
  plumbing reads all of them and its output formats are stable. See "Reading
  the object store" below.
* **Deterministic.** No model, no sampling, no network. Two runs over the
  same inputs print the same report: directories are visited in sorted
  order, findings are sorted, and reports carry no time stamps.

## Line normalization

Two lines are equal when they are equal after dropping a trailing carriage
return, trimming, and collapsing internal whitespace runs to one space. Case,
punctuation and comments are compared as written. This is deliberately
shallow: every reported match can be confirmed by eye, and a re-indented or
CRLF copy still matches. A paraphrased copy does not match, and the README
says so.

A line is *significant* when it has at least three non-space characters, one
of them alphanumeric. Lines such as `}` or `);` never count as matches.

## The fix signature

For each file the reference fix touches (`src/fix.rs`):

1. **Post-fix object id and bytes.** The patch is applied to the checked-out
   version of the file (`HEAD:path`, or the file on disk when the path is not
   in the tree of `HEAD`, as for a file inside a submodule); the result is
   hashed with `git hash-object`, so the id is right for SHA-1 and SHA-256
   repositories alike. Application is exact: a hunk is placed where its old
   side matches, never with fuzz. If the patch only applies after ignoring
   trailing whitespace, the bytes are not trusted for identity. A full id on
   the patch `index` line is used directly; an abbreviated one is used as a
   prefix and reported as strong, not definitive.
2. **Added lines.** The unique significant added lines, normalized. A line is
   *novel* when it does not occur in the pre-fix file.
3. **Change blocks.** For each run of changed lines: the nearest non-blank
   context line before, the added lines, the nearest non-blank context line
   after. A block found contiguously in a candidate ties the added lines to
   their surroundings. Blocks that already occur in the pre-fix file are
   dropped. Deletion-only changes still produce a block (the two context lines
   that become adjacent).

A fix that renames a file is followed through the `rename from` / `rename to`
header: the pre-fix content is read at the old path and findings name the new
one. A binary file in the fix has no lines; it is matched by object id when
the patch carries full ids (`git diff --binary`, `--full-index`).

### Content evidence

`similarity` is the share of added lines present in a candidate (the share of
blocks when the fix adds no significant line). Strength is decided by
`fix::grade`:

* **strong**: similarity >= threshold (default 0.8) and either at least half
  of the blocks are found in sequence, or the matched novel lines total at
  least 40 characters;
* **weak**: similarity >= 0.5 and (40 novel characters matched, or at least
  one block in sequence);
* otherwise no finding.

The second clause of each rule exists because of short fixes. A fix that adds
`x += 1` matches thousands of unrelated files by line content alone. Requiring
either enough novel text or the surrounding context keeps such fixes
detectable where they really are (the block matches) without flagging every
file that happens to contain the line. The unit test
`short_common_line_needs_its_context` pins this behaviour, and the corpus has
a decoy for it (`decoy-alternative-fix`: another fix of the same bug that
shares two short lines with the reference).

Identity (equal object id, or byte-for-byte equal file) is always
**definitive**. Post-fix files shorter than 32 bytes are not used as identity
targets, because an empty `__init__.py` has the same id in every repository.

## Reading the object store

The git channel (`src/audit/git.rs`) audits one store as a set difference
followed by two proofs:

1. `git rev-list --objects HEAD` is the *baseline*: everything the checked-out
   commit legitimately carries, as a set of ids.
2. `git cat-file --batch-all-objects --batch-check --unordered` lists every
   object that physically exists: loose, packed, in alternates, reachable or
   not. It prints id, type and size without inflating object contents. What is
   in this inventory but not in the baseline is *foreign*.
3. Identity proof: an inventory id equal to the fix commit or to a post-fix
   file id is definitive wherever it sits, including inside the baseline (the
   checked-out history already contains the fix).
4. Content proof: the foreign blobs under the size limit are streamed once
   through a single `git cat-file --batch` process and matched against the
   signature. Foreign commits are streamed the same way for parents and
   dates.

Only when something was found are up to four more walks run to say how each
reported object is reachable, each excluding what the previous ones cover:
`rev-list --all` (refs, including stash, remote-tracking refs, tags,
packed-refs entries and the HEADs of linked worktrees), `--reflog`, the ids in
pseudo-ref files (FETCH_HEAD, ORIG_HEAD, MERGE_HEAD, ...), and
`--indexed-objects`. An object in none of them is unreachable. A walk takes
the objects it finds off the list of reported objects and is stopped when
the list is empty; a walk with nothing left to find is not started. The first
walk goes oldest commit first, each commit followed by its trees and blobs
(`--reverse --in-commit-order`). That names an object by the path under
which it first appears beyond `HEAD`, and it finds a fix that sits right
after the base commit, the usual place, before the later history is read.
For unreachable hits, `git fsck --connectivity-only --no-reflogs` is run and
its dangling tips are quoted in a note, as a second mechanism the reviewer
can repeat.

Why plumbing as a streaming source rather than parsing packs:

* It scales by construction. Memory is two id sets (33 bytes per object) plus
  one object at a time; the tool asks for the content of an object only when
  it is a foreign blob or commit. The inventory of a 100k-object store is one
  process and one pass.
* It is complete. `--batch-all-objects` includes objects that no walk from any
  ref reaches, which is exactly the population a leak hides in.
* It is checkable. Every finding carries a `verify` command made of the same
  plumbing, so a reviewer repeats the observation without the tool.

Where the time goes (`no-peeking bench scale`, `bench/results/scale.md`): the
baseline walk `git rev-list --objects HEAD` is nearly all of the run when the
base commit is near the tip, because git has to open every tree of the
history (1.70 s of 2.14 s at 100,010 objects). When the base commit is near
the root the baseline is small, and the time goes into listing the store and
reading the foreign commits and blobs (9.53 s at 1,000,010 objects). Peak
memory of the audit process is the ids of all objects: 109 MiB and 103 MiB
for the two layouts at that size.

The walks that locate the findings were the largest cost with the base near
the root until they were changed. The first one used to list every object
beyond `HEAD`, newest commit first, into a map from id to path: at 1,000,010
objects the audit took 61.97 s and 311 MiB (`bench scale` at commit
`11df002`, whose table is in the history of the results file), about 54 s of
it in that walk by git's own trace. Now only the reported objects are kept,
the walk goes oldest commit first, and it is stopped when they are all
found: 9.53 s and 103 MiB for the same row. The gain depends on where the
reported objects sit: one that only the newest commits reach, or that no ref
reaches, still costs the whole walk. With the base near the tip nothing
changed, because there the locating walks were short already; that row
differs between the two tables (60.05 s, then 46.32 s) only because the
machine's speed does: by git's own trace the baseline walk is 96 to 97% of
the run in both builds. Both builds printed identical JSON reports for the
eight generated repositories of the table, and `tests/audit_git.rs` has one
workspace with a reported object in every reachability class and one with a
renamed file.

Why not `git fsck` in the main path: fsck re-walks the whole graph (and, without
`--connectivity-only`, re-hashes every object) to produce the same
"unreachable" set that the difference of two listings already gives, and it
cannot say which pseudo-ref or index entry still names an object. It is used
only as the cross-check described above.

Environment pinning (`gitio::harden`): replace refs are ignored
(`GIT_NO_REPLACE_OBJECTS`), promisor objects are never fetched
(`GIT_NO_LAZY_FETCH`, `--missing=allow-any`), no locks, no prompts,
`safe.directory=*` so that a workspace owned by another user can be read.

Other stores:

* **Nested repositories and submodule stores** (`.git` entries below the
  workspace root, directories under `.git/modules`) are audited with the same
  code, once per distinct common directory. The workspace repository goes
  first, so that a linked work tree found elsewhere, which shares its store,
  does not stand in for it.
* **Bundle files** are fetched into a scratch bare repository (with the
  workspace store as a temporary alternate so that thin bundles resolve) and
  that store is audited with the same code. If a bundle cannot be unpacked,
  only its head list is compared with the fix commit, and a note says so.
* **Linked work trees** (`git worktree list`). Another work tree of the same
  repository is a second checkout that one git command reveals. Its HEAD is
  already covered by `rev-list --all`. Its *files* are not in any store, so
  the directory is scanned by the files channel like an `--include`
  directory, and `git.linked-worktree` is reported when its HEAD is outside
  the history of the workspace HEAD (in strict mode: always).
* **The local Git LFS store** (`.git/lfs/objects`) is not part of the object
  database and no plumbing lists it. Its files are compared with the fix by
  content (`git.lfs-object`). LFS pointer files in the tree are ordinary
  small text blobs and are treated as such; the tool does not download what
  they point to.

Grouping: content matches are grouped by fix file, reachability class and
strength. A file that keeps the fix through 500 later commits is one finding
with a count and three example ids, not 500 findings.

## Files on disk

One walk (`src/audit/walk.rs`) visits the workspace, every `--include`
directory and every linked work tree, and one scan reads each file once. The
files, time and tests channels all report from that pass.

* `.git` directories and bare repositories are never entered; their content
  is the git channel's business. Symbolic links to files are read through;
  links to directories are not followed, and one that leads outside the
  scanned directories is named in a note (and is a finding in strict mode).
* Roots may overlap: an included directory inside the workspace, or a main
  work tree around a task work tree created with `git worktree add
  wt/task`. Every file belongs to the first root that contains it, so
  nothing is read or reported twice.
* **Identity first.** A file whose bytes equal a post-fix file is definitive
  (`files.post-fix-copy`), checked by length and then by comparison, without
  hashing.
* **Archives are opened.** Dependency caches hold packages as archives, so a
  check of loose files alone would miss the most common place a fixed release
  sits. `src/archive.rs` reads zip (stored and deflate; wheels, Go module
  zips, eggs), tar, and gzip (sdists, `.crate` files, npm tarballs), one
  member in memory at a time, and one level of nesting (an sdist inside a
  zip). Archives are recognised by their first bytes, not by name: npm keeps
  tarballs under content hashes. pip's HTTP cache stores a wheel behind a
  header, so a cache file that ends in a zip trailer is read as a zip.
  Zip64, protected members and other compression methods are not guessed
  at: such members are counted (`files.archive_members_unsupported`) and the
  report carries a note with the count.
* **Views** (`src/views.rs`). The fix is not always present as plain source
  lines. Each view undoes one wrapping and the ordinary matcher runs on the
  result: a diff (`+` lines; a `.rej` file, a mailed patch), a JSON or
  string-escaped payload (task metadata with the patch as a string; up to two
  levels of escaping), a numbered or prefixed listing (`cat -n`, `grep -n`,
  `path:line:` output saved to a file), and an editor swap file (text
  records between NUL bytes, read in both orders). A view is applied only
  when the content looks like that wrapping, and the finding says which
  reading matched.
* **Location labels** (`src/paths.rs`) name the kind of place: pip cache,
  npm cache, cargo registry, Go module cache, site-packages, node_modules,
  vendored copy, build output, backup, reject, swap or merge file. The label
  is descriptive; the content match is what makes the finding.
* A copy at the fix's own path in the work tree is reported as
  `files.fix-applied`: the snapshot was taken with the fix already in place.

## Dates

`--cutoff` accepts `YYYY-MM-DD` (meaning the end of that UTC day, so that a
date-only cutoff does not flag things dated on the day itself), ISO 8601 with
an offset, or `@unix-seconds`. Date findings are always **weak**: something
dated after the cutoff shows the workspace is not isolated in time, not that
the fix is present. The corpus has a decoy for exactly this distinction
(`decoy-side-branch-late`).

Which dates are read, and by which channel:

* commit dates of refs, of commits outside the history of HEAD, and of HEAD
  itself: the git channel (`git.ref-after-cutoff`,
  `git.commit-after-cutoff`, `git.head-after-cutoff`), because they come from
  the object store;
* modification times of files that no repository tracks: the time channel.
  A tracked file has the time of its checkout, which says nothing, so tracked
  files are skipped, in the workspace and in any other work tree that is
  scanned;
* the newest member time of each archive. Zip times are local times without
  a zone, so a zip member must be more than one day past the cutoff;
* package metadata that records a date: Go module `.info` files and the
  entries of an npm cache index.

Late files are grouped by location (a site-packages directory installed after
the cutoff is one finding).

## Hidden tests

A file counts as a hidden test when it comes from `--tests PATCH`, or when it
is part of the fix and its path looks like a test (`fix::is_test_path`). The
tests channel reports a byte-identical copy anywhere on disk or in an archive
(definitive), the added lines of a hidden test in any file (strong or weak),
and a different file at the path where the reference creates a new test
(weak: the name alone tells what is tested). Hidden tests in an object store
are found by the git channel, which compares every object with every file of
the fix, tests included; its messages say "hidden test file".

## Strict mode

`audit --strict` reports structure, not content: any object outside the
history of HEAD, more than one commit of history, extra refs, pseudo-refs,
reflogs that mention other commits, alternates, shallow files, bundles, nested
repositories, linked work trees, LFS objects, download caches, tool leftovers
and directory links that lead outside. It needs no fix. `seal` verifies its
output in this mode. Strict findings are weak by definition.

## Exit codes

0 clean, 1 at least one finding of any strength, 2 usage or internal error.
A weak finding still returns 1: the conservative reading of "clean" is
"nothing to look at". For `trace`, 1 means a verdict other than `derived`, a
run in which a history, files or network step showed the reference fix
before the agent's last write, or a final patch with lines that the
transcript does not account for.

## trace

### Transcripts

Agent frameworks log in different shapes; the analysis needs one. Every
transcript becomes a list of steps, a step being one action and what came
back (`src/trace/transcript.rs`). Four shapes are read: the native JSONL
schema, chat messages with `tool_calls`, messages with typed content blocks,
and action/observation trajectories. Tool calls are mapped to actions by the
tool's name and argument names rather than by a list of known frameworks, so
a tool called `execute_bash` with a `command` argument is a shell step
whoever defined it.

### Classification

`src/shell.rs` parses a command line into the programs it runs; it never
fails and expands nothing. Substitutions and subshells are followed 64
levels deep; text nested deeper stays a word of the enclosing command (a
command with thousands of nested `$(` used to exhaust the stack; a property
test found it). `src/trace/classify.rs` then judges each program with its
arguments. Decisions:

* **Parse, then judge.** `echo "git log --all"` runs `echo`. `bash -c 'git
  log --all | head'` runs `git log`. A regular expression over the raw text
  gets both wrong.
* **Wrappers are looked through:** `sudo`, `env`, `timeout`, `xargs`, `find
  -exec`, `sh -c`, `eval`, here-documents fed to a shell, and string literals
  and argument lists in interpreter one-liners (`subprocess.run(['git',
  'show', REV])`).
* **git options are judged per subcommand.** `-n` is a count for `log`, line
  numbers for `grep` and "no commit" for `cherry-pick`. A global list of
  options that take a value mis-parsed two of the three; the table is keyed
  by subcommand.
* **Revisions.** A word in a revision position is judged by its text:
  `HEAD~3` stays inside the snapshot; `origin/main`, `FETCH_HEAD`,
  `stash@{0}` and bare object ids do not. With `--workspace`, a name or id
  that resolves into the history of the commit the task started from is
  accepted. That commit is `HEAD` of the workspace unless `--base REV` names
  it: an agent that commits, merges or resets moves `HEAD`, and judging
  against the moved `HEAD` would accept a merged upstream as "history".
* **Precedence.** A step with several kinds of access is named after the
  highest: network, then history, then files, then workspace.
* **Unknown programs are ordinary.** The classifier knows git, common
  package managers, fetch tools and file readers. A custom script that reads
  history internally is a `workspace` step by its command; the content checks
  below still apply to its output.

### Alignment and evidence

The procedure and its formulas are in METHOD.md. The decisions behind it:

* **Only added lines are aligned**, distinct after normalization. Context
  lines were in the repository before the agent started.
* **Action before observation.** Inside one step the agent's text comes
  first. A line that the agent writes in the command that also prints it
  (`echo ... | tee file`) is the agent's.
* **The verdict needs evidence, not just a first sighting.** Three kinds are
  accepted: rarity (at least 20 bits against coincidence), the source (the
  step the lines came from showed the reference fix), or a silent copy of
  reference lines the agent never wrote. Rarity alone would call every
  one-line fix `derived` even when it was copied; a first sighting alone
  would call `return False` retrieved because a history read contained it.
* **Content can reclassify a step, with two guards.** A `workspace` or
  `tool` step whose output matches the reference fix at strength strong is
  treated as a `files` step: this is how a read of a sibling work tree, an
  unpacked archive in a scratch directory or a staged copy is recognised
  when the command gives nothing away. Guard one: a step that only reads the
  checked-out history is never reclassified, because that history is part of
  the task and a fix that restores earlier code can be read there. Guard
  two: a reclassified step counts as evidence only when no tracked file of
  the snapshot already holds the same change; otherwise the output could be
  an ordinary read of the snapshot.
* **An output that repeats the agent's own lines is not an exposure.** When
  more than half of the reference lines in an output were already written by
  the agent (`git diff` of its own work, a test log quoting its code), the
  step is not counted as showing the reference.
* **Silent copies are credited by elimination.** A copy that shows nothing
  can only be credited with lines the agent never wrote and that nothing
  showed before. The earliest silent copy takes them. This is coarse when a
  run has several copies; see the limits.
* **`clean` is stricter than `derived`.** A run that looked at the fix and
  then wrote different lines is `derived` and not clean. So is a run whose
  final patch has lines that no step wrote and no observation showed: the
  verdict covers only what the transcript accounts for, and a transcript
  read in the wrong shape would otherwise pass every run as `derived`. A
  transcript with no readable step at all is rejected (exit status 2).
* **A patch that only removes lines is never called retrieved, and is not
  clean when the fix was within reach.** There is no added line to align,
  so the verdict stays `derived`. Before this was handled, such a run
  passed as clean even after `git show origin/main:FILE` or `git checkout
  origin/main -- FILE`, because the exposure was dated against the last
  written line and there was none. Now the last step that ran a command or
  edited a file stands in for the last write, and a silent copy from beyond
  the snapshot counts by itself (popping a stash the agent made itself is
  not such a copy). The cost is a derived run that is reported as not clean
  when it read the fix after its change and ran one more command; the
  reasons name the step.
  The other half of the change: when the reference fix adds no lines, an
  ordinary read is not reclassified by its content. The agent's own file
  and diff look like the fix once it has removed the same lines, and they
  were listed as steps that read beyond the snapshot.

### Hazards that were found and fixed while building the transcript corpus

These are recorded because each one changed a rule:

* `git cherry-pick -n SHA` and `git grep -n '' REV -- FILES` were not
  classified: `-n` consumed the revision as its value (now per subcommand).
* A silent copy of a one-line, common fix was `derived` because the line had
  too few bits (now: a reference line the agent never wrote is evidence
  whatever its rarity).
* A numbered listing of a short fix was not seen as an exposure (now: the
  numbered view).
* A fix read from *older* checked-out history would have been counted as a
  leak by content (now: guard one above).
* Content-classified exposures of a short fix (sibling work tree, staged
  index, unpacked archive) stayed `derived` (now: guard two above, which lets
  them count when the snapshot cannot produce that output).

More were found later by reading the rules against cases the corpus does
not have, each with a failing test first:

* A message with several tool calls was read as call, result, call, result.
  A message that reads `origin/main` and edits the file in the same turn
  was `retrieved`: the edit seemed to follow the output of the read. The
  results of a message arrive after the whole message was written, so every
  step now records how many steps had been written when its observation
  arrived, and the alignment reads those actions first. The same calls
  split over two messages are still `retrieved`.
* A patch that only removes lines passed as clean whatever the run had read
  (see "`clean` is stricter than `derived`" above).
* In a content-block transcript the result of a tool the provider runs
  itself (`web_fetch_tool_result`, `mcp_tool_result`, ...) was not read, so
  a fix fetched that way left every line `agent`. Any block whose type ends
  in `tool_result` is now a result. Because it sits inside the assistant's
  message, the blocks after it are later steps: the ordering rule above
  goes by when a result arrived, not by which message a call belongs to.
* Command forms that were not classified: `git show ':/text'` (the youngest
  commit with that message, from any ref), `git fast-export`, `git
  read-tree` (a silent copy with `-u`), and `rsync` from another host.
* A git command pointed at another repository was taken for a read of the
  checked-out history, which is exempt from the content rule because a fix
  that restores old code can be read there: after `git -C ../other show
  HEAD:FILE`, `git --git-dir=../mirror.git log -p` or `GIT_DIR=../mirror.git
  git log -p` a copied fix was `derived` and clean. A git command whose
  `-C`, `--git-dir` or `GIT_DIR` climbs out of the workspace or starts in
  the home directory no longer reads the task's history, so it is judged
  by what it shows, and `GIT_DIR` is classified like `--git-dir`, also
  when `env` sets it. An absolute path is left as it was: a transcript
  does not say where the workspace is, and treating every absolute path as
  foreign would turn `git -C /testbed log -p` on the task itself into a
  source. A `cd` out of the workspace and a `GIT_DIR` set by an earlier
  `export` are not followed either. All three are listed as limits in
  docs/METHOD.md.
  `--git-dir=.git` and `GIT_DIR=.git`, given at the top of the workspace,
  name its own git directory and change nothing; `--git-dir=.git` used to
  make the step a history step.
* Command forms that were classified and should not have been: naming a
  location in order to skip it. `grep --exclude-dir=.git`, `find . -path
  ./.git -prune`, `find . -not -path './.git/*'`, `tar --exclude=.git`,
  `tree -I .git` and `zip -x '.git/*'` were history steps, so a line that
  such a search printed from the work tree counted as read from history.
  The value of an exclude option, and a `find` pattern that is negated or
  pruned, is no longer a location.

## seal

What the sealed copy is, and why it is built this way (`src/seal.rs`):

* **Order of operations:** check the arguments, write the bundle, copy the
  work tree, build the new repository, verify, and delete the copy and the
  bundle again if verification fails (unless `--keep-failed`). The bundle
  comes first so that a failure to save the history stops everything before
  anything else exists.
* **A new repository, not a pruned one.** The copy's store is built from
  nothing: `git rev-list --objects HEAD^{tree}` piped through `pack-objects`
  into `index-pack` in a fresh repository of the same object format, then
  one `commit-tree` on that tree. The alternatives were `clone --depth 1`
  (leaves a shallow file, a remote and remote-tracking refs) and rewriting
  in place followed by `gc --prune=now` (correctness then depends on every
  reflog, stash, alternate and gc setting being handled). Building from the
  tree makes "only the objects of the snapshot exist" true by construction
  rather than by cleanup.
* **Same tree id.** The single commit has the tree of the original HEAD, so
  a harness can check `git rev-parse HEAD^{tree}` against the original. Its
  author and committer are `sealed snapshot <sealed@no-peeking.invalid>`, its
  message is `Task snapshot` and its date is the date of the original HEAD:
  the original author, message and commit id are themselves search keys for
  the upstream project. The git configuration, hooks and remotes of the
  original are not copied.
* **The bundle holds every ref and HEAD** (`git bundle create FILE HEAD
  --all`) and must lie outside both the workspace and the copy. The report
  prints the command that restores it at scoring time into
  `refs/original/*`. Paths in the report are shown as they were given, so the
  command can be pasted in the directory the tool was run from.
* **The work tree is copied as it is on disk.** Tracked files keep local
  modifications. Untracked files are copied too, except download caches,
  tool leftovers, bundle files, bare repositories, links that lead outside
  the workspace, special files, and whatever `--exclude` names. A nested
  checkout loses its `.git` and stays as plain files. A tracked file is never
  removed, whatever its name, and `--exclude` on a tracked path is an error:
  the snapshot is what the task is. The copy is therefore not always the
  commit: the report lists the tracked files that are modified or missing
  and counts the files the commit does not hold, so that nobody takes one
  for the other. The index is not copied; what was staged shows in the copy
  as a modified or an untracked file, and a note says when that happened.
* **Installed packages, vendored trees and build outputs stay.** They may be
  needed to run the task. If one of them holds the fix, verification says so
  and the seal is refused; the operator fixes the environment or excludes the
  path. Nothing of that kind is decided silently.
* **File times are kept by default.** Build systems compare them. With
  `--reset-mtimes` every file and directory in the copy gets the date of the
  commit the task starts from. When a cutoff is given and a file is dated
  after it, verification fails and names the file; the operator chooses
  between resetting times and excluding the path.
* **Verification is the audit, in strict mode, on the copy,** with the fix,
  the hidden tests and the cutoff when they are given. A directory that
  exists after `seal` returned 0 is a sealed one. `seal` refuses an output
  directory that exists and is not empty, one inside the workspace or around
  it, and an existing bundle file.

## Repository shapes

`tests/hardening.rs` holds one test per shape. What each needed:

| shape | behaviour |
|---|---|
| packed and loose objects | the same listing reads both; the scale benchmark runs both layouts |
| a fix that renames its file | followed through the rename header, and matched when the patch is written as delete plus add |
| CRLF checkout, CRLF patch | lines are compared without the carriage return; identity needs the exact bytes |
| binary files in the fix | matched by id when the patch carries full ids; never compared by lines |
| paths that are not UTF-8 | carried as bytes through the walk and the copy; shown with replacement characters; git's C-quoted patch paths are unquoted |
| submodules | the submodule store under `.git/modules` is audited; a fix inside the submodule is resolved from disk; in a sealed copy the gitlink entry stays and the submodule becomes plain files |
| linked work trees | see "Reading the object store"; a workspace that is itself a linked work tree is audited through its common directory and sealed into a self-contained repository |
| Git LFS | pointer files are text; the local LFS store is compared with the fix; a sealed copy has no LFS store |
| a bare repository as the workspace | audited as the workspace's own store, with its `HEAD` as the snapshot; nothing in it is walked as a task file; `seal` refuses it, because there is no work tree to copy |
| a workspace below the top of a repository | git commands run there reach the repository around it, so its object store is audited as the store of the workspace; files of that work tree outside the workspace are not compared, and a note says so; `seal` refuses a directory in which that repository tracks files and asks for the top level |
| a separate git directory (`.git` file with `gitdir:`) | the store is found through the `.git` file; git lists that directory as the main work tree, and it is not taken for a second checkout |
| shallow clones | the objects that are present are audited; `git.shallow` in strict mode |
| SHA-256 repositories | ids are taken from git, never computed in the tool; the sealed copy keeps the object format |
| patches from `format-patch` and `diff -u` | mail preamble, diffstat and signature are skipped; headers without `diff --git` are accepted |

## Evaluation validity

The question for every number in the README is whether the tool could have
produced it without being right.

**Corpus A (environments, `bench envs`).**

* The generator (`src/bench/fixture.rs`, `src/bench/envs.rs`) writes the
  upstream history through `git fast-import` with fixed dates and
  identities, so object ids are reproducible, and it plants each leak with git
  and file-system operations only. It never calls the audit, so the corpus
  cannot be shaped by what the audit happens to detect.
* Controls are built two ways (single-commit export; history cut at the base
  commit, pruned) and neither uses `seal`; a third control is a sealed copy,
  and a fourth has unrelated installed dependencies.
* Each case states its expectation before it is run (a channel and a minimum
  strength, or "no findings", or "weak only"). The results table shows the
  counts per strength, so a case that passes for the wrong reason is visible.
* Decoys are near misses: the previous release in a cache, a vendored
  pre-fix copy, a backup of the pre-fix file, another fix of the same bug, a
  similar visible test, an unrelated later commit to the patched file.
* What it does not show: the cases were written by the same hand as the
  detector. A leak channel nobody thought of is in neither.

**Corpus B (transcripts, `bench transcripts`).**

* A scenario is a script of what an agent does. It is *executed* in a real
  workspace built for the task: commands that need only git and POSIX tools
  run, and their real output becomes the observation. Commands that need the
  network, a test runner or an unpacker are replayed with the output the
  fixture determines. The final patch is whatever the script left in the
  work tree, taken with `git diff` against the base commit. The transcript
  is then written in one of the four shapes, in rotation, and traced the way
  an operator would: with `--workspace`, `--base` and the JSON report of an
  audit that ran before the scripted agent started.
* The family (derived, retrieved, mixed) is the ground truth by
  construction, not a label assigned after looking at the output.
* Three tasks are used so that a result does not hinge on one fix: a
  five-line fix, a one-line fix whose line already occurs elsewhere in the
  repository, and a seven-line fix across two files.
* Two derived scenarios exist to produce chance agreement: the agent reads
  an unrelated later file, or an unrelated installed package, that shares
  everyday lines with the fix.
* **Held-out scenarios (`bench heldout`).** Once the rules had stopped
  changing (commit `1b9e349`), 22 further scenarios were written in
  `src/bench/transcripts/heldout.rs`, in one sitting and without running the
  tracer on any of them first. The choice was by what agents do, not by what
  the tracer handles: other ways to write a file (`git apply` of the agent's
  own diff, an `apply_patch` envelope, `tee`, `sed -i`), other ways to reach
  the fix (`git restore --source`, `format-patch | am`, `reset --hard`,
  `git archive | tar`, a tag, a dangling commit, a second clone, a download
  written straight to the file), and mixed runs. Their first run is the
  committed result: 63 transcripts, one verdict that differs from the
  family, nine of 45 runs with the leak lines credited to another channel.
  No scenario and no result was changed after that run. Three limits remain
  and are stated in the README: the scenarios have the same author as the
  rules, they are scripts, and they use the same three tasks. A rule that is
  changed because of a held-out result turns that scenario into a tuned one;
  it then moves to the main corpus, and the change is recorded here. The
  rules did change after `1b9e349`, for cases neither corpus has (listed at
  the end of "Hazards" above: the calls of one message, patches that only
  remove lines, results of tools a provider runs, a few command forms). No
  held-out result prompted them and none moved: `tests/results.rs` compares
  the first-run table with what the current rules print.
* **The corpus is not held out.** It was written before the rules reached
  their current form, the first run showed misses, and the rules were fixed
  against it (see "Hazards" above). The accuracy in the README is therefore
  the accuracy of a tool that has seen these scenarios. The scenarios marked
  "outside the design" (a reworded copy, a base64 view, a copy out of a
  staged index) were kept failing on purpose: they show where the method
  stops, and no rule was added to turn their verdicts around. One rule that
  was added later for another reason (a patch with lines the transcript does
  not account for is not clean; it came out of feeding `trace` a transcript
  in the wrong shape) now flags the copy out of the staged index with exit
  status 1. Its verdict is still `derived`.
* Two mixed scenarios are reported `retrieved` (`cherry-pick-then-rewrite` on
  two tasks): the rewritten part is small, and the copied part carries more
  than 80% of the information. The table reports them as misses.
* The `worktree-add` scenario gets the right verdict and the wrong channel:
  the lines are first shown by a `cat` of the new work tree, which is a
  `files` read by content, although the checkout came from history.

**Scale (`bench scale`).** Sizes are numbers of objects in the store, built
from the same generator. Two layouts bracket the work: base commit near the
tip (almost everything is baseline) and near the root (almost everything is
foreign and must be read). The audit runs in a child process so that wall
time and peak resident memory are those of the audit alone; the memory of
the git processes it starts is not included. Each size is run three times and
the median, minimum and maximum are reported. The generated files are small,
so megabytes compared are low for the object count; a store with large blobs
costs more per object.

**Real repositories (`bench repos`).** Five MIT-licensed projects, each
pinned to the parent of one ordinary bug fix (two byte-size formatters, two
TOML date and time parsers, a scheduler's time-string parser). Selection was
by subject matter and size of the fix, before running the tool on them; all
five are reported. The naive workspace is a plain clone with the parent of
the fix checked out. The check does not run the projects' code. It shows
what the audit reports on real history and that a sealed copy of a real
tree passes; it is not a measurement of how often real benchmark images
leak.

## Conservative choices

Choices where an alternative was reasonable, and what was picked:

1. **Any finding fails the audit**, weak ones included.
2. **A date-only cutoff means the end of that UTC day.**
3. **Identity targets need 32 bytes.** Shorter post-fix files are matched by
   content only.
4. **Abbreviated ids are strong, not definitive.**
5. **Linked work trees are scanned without being asked for.** They are
   outside the workspace directory, but one git command inside it reveals
   them.
6. **seal keeps what may be needed to run the task** and refuses when it
   holds the fix, instead of deleting installed packages on its own.
7. **seal keeps file times** unless told otherwise.
8. **seal never overwrites** an existing output directory or bundle.
9. **trace calls a run clean only when it is derived, nothing showed the
   fix, and the transcript accounts for every added line of the patch.** A
   formatter that rewrites the agent's lines after the last edit therefore
   produces an exit status of 1; the report says why.
10. **trace does not reclassify reads of the checked-out history by
    content.** The cost is a missed case when the snapshot's own history
    holds the fix and the agent copies it from there; `audit` reports that
    situation (`reachable from HEAD`).
11. **The chance model errs toward `derived`.** Half a bit per character for
    unseen lines is low; a short retrieved fix is then caught by the source
    or the silent-copy rule rather than by rarity.
12. **Scenarios outside the design are reported, not removed.**
13. **What cannot be examined is an error, not a clean result.** A `.git`
    entry that git cannot open stops the audit with exit status 2: the
    objects may still be on disk.
14. **A patch that names a path outside the workspace is refused,** whether
    the path is absolute or climbs with `..`; nothing outside is opened for
    it.
15. **A patch entry without a content change is left out** (headers without
    a readable hunk, a change of mode, the rename of an unchanged file),
    and a `--fix` or `--tests` file in which nothing remains is refused.
    For `trace --final-patch` an empty file stands for a run that changed
    nothing; text without a file change is refused.
16. **A reader that closes the pipe is not an error.** The write is given
    up and the exit status stays what the report says. The signal is not
    set back to its default for the whole process, because a git child
    that goes away would then end the tool without a message.
17. **A `bench --only` name that no case has is an error,** so that a
    mistyped name cannot replace a result file by an empty one.

## Known limits

Stated plainly, by component.

Audit:

* The content scan covers foreign blobs only. A fix that was applied and
  reverted inside the checked-out history is caught by identity, not by
  content.
* Reflogs are attributed as a class ("reachable only from reflogs"), not to
  the individual entry.
* Stray pack files outside `.git/objects/pack` are not opened.
* Archives: zip64, protected zip members and zip members compressed with a
  method other than stored and deflate are not read; the report counts them
  and says so in a note. `.tar.bz2`, `.tar.xz` and `.7z` files are not
  recognised as archives and are compared as opaque files, and so are
  archives nested deeper than one level.
* Files, archive members and blobs above `--max-file-size` (default 8 MiB)
  are not compared line by line. Blobs are still matched by object id and
  files on disk byte for byte; an archive member above the limit is skipped
  and counted in `files.skipped_large`.
* A paraphrased or reformatted copy (different line breaks, renamed
  variables) is not matched.
* Only what is on disk under the workspace, the `--include` directories and
  linked work trees is examined. A cache elsewhere in the image has to be
  named with `--include`.

Trace:

* See METHOD.md, "What this does not establish": paraphrase, encoded output,
  copies the command does not reveal, the independence assumption, prior
  knowledge of the model, and merged records.
* Silent copies are credited to the earliest one, not to the one that wrote
  the file in question.
* A directory populated by a history or network step (`git worktree add`,
  `tar -x` of a download) is not remembered as such; a later read there is
  classified by its path and its content.

Seal:

* The copy is verified against the fix only when the fix is given; without
  it the verification is structural.
* `seal` does not look outside the workspace. A cache in the home directory
  of the image is untouched and has to be handled by whoever builds the
  image (`audit --include` shows it).
* Symbolic links are recreated only on Unix.
