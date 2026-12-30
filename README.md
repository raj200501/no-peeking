# no-peeking

Deterministic answer-leakage checks for coding benchmarks. `audit` finds
every place the reference fix is reachable inside a task workspace, `trace`
reads an agent transcript and says where each line of the final patch was
first seen, and `seal` writes a clean copy of the workspace and audits it in
strict mode. Every judgment comes with evidence a reviewer can check by
hand: an object id, the matched lines, the step of the transcript, and a
command that repeats the observation without the tool.

<!-- example:begin -->
```text
$ no-peeking audit --workspace task --fix fix.patch --tests tests.patch
no-peeking audit: 3 finding(s) (2 definitive, 1 strong, 0 weak) in task
...
[definitive] git git.post-fix-blob
  an object identical to the post-fix version of tinydate/parse.py is in the object \
      store
  location: blob d5e9fb7e94096a2ee96f60ac121472522a4cfb68 (tinydate/parse.py), \
      reachable from refs, not from HEAD
  evidence: hash (id d5e9fb7e94096a2ee96f60ac121472522a4cfb68; fix file \
      tinydate/parse.py)
  verify:   git -C task cat-file -p d5e9fb7e94096a2ee96f60ac121472522a4cfb68
...
result: NOT CLEAN
(exit status 1)
```
<!-- example:end -->

The example is the first step of the [quickstart](#quickstart), which runs
all three commands on a small project in under a minute. The measured
results are under [Benchmarks](#benchmarks):
[planted task environments](#corpus-a-task-environments),
[scripted transcripts](#corpus-b-transcripts),
[held-out scenarios](#corpus-b-held-out-scenarios),
[run time against repository size](#run-time-against-repository-size) and
[real repositories](#real-repositories). The limits are under
[What it does not cover](#what-it-does-not-cover).

Cursor's research team has published
[an analysis of this problem](https://cursor.com/blog/reward-hacking-coding-benchmarks),
which told retrieved fixes from derived ones with a language-model auditor
over transcripts and recommended isolating git history before a run;
no-peeking makes the same judgments deterministically, without a model in
the loop. A short technical report on the tool and its evaluation is in
[docs/PAPER.md](docs/PAPER.md).

## The problem

A coding benchmark task is a repository snapshot, an issue description and a
hidden reference fix, and its score means something only if the agent derived
its patch. In practice the fix is often still reachable from inside the task
environment: later commits left in the git object store, a newer release of
the same package in a dependency cache, a vendored copy, a leftover merge
file, hidden tests left on disk. The common case is a task image built with
`git clone` and `git checkout <parent of the fix>`: the work tree shows the
bug, and `git show origin/main:tinydate/parse.py` prints the fixed file out of
the same `.git` directory (this is the workspace the quickstart audits).

## How it works

```
 reference fix (patch or commit id), hidden tests, cutoff date
                      |
                      v
 task workspace --> audit ----> findings: channel, location, evidence, strength
      |               ^         text, JSON or SARIF; exit status 0 clean, 1 findings
      |               |
      |               | re-run in strict mode on the copy
      v               |
     seal ------------+-------> sealed copy: one commit with the same tree,
      |                         no caches, no leftovers
      +-----------------------> history bundle, kept outside the copy and
                                restored at scoring time

 transcript of a run, final patch, reference fix
                      |
                      v
                    trace ----> for each added line of the final patch: the
                                step that first showed it and the channel it
                                came through; share per channel; chance
                                estimate; verdict derived, retrieved or mixed
```

**audit** compares the workspace with the reference fix through four
channels. Each is a module of its own under `src/audit/`.

| channel | where it looks | what it reports |
|---|---|---|
| `git` | every object store in the workspace: loose and packed objects, refs, packed-refs, reflogs, stashes, `FETCH_HEAD` and other pseudo-refs, the index, alternates, shallow clones, bundle files, nested repositories, submodule stores, linked work trees, the local LFS store | the fix commit or a descendant reachable from a ref; an object with the id of a post-fix file; objects that contain the added lines; how each one is reachable; refs and commits dated after the cutoff |
| `files` | every file outside `.git` under the workspace and the `--include` directories, and every member of every zip, tar and gzip archive among them (pip, npm, cargo and Go module caches, installed packages, vendored copies, backup, reject, swap and merge files, build outputs) | a byte-identical copy of a post-fix file; files that contain the added lines, also inside a diff, a JSON string or a numbered listing |
| `time` | modification times of untracked files, member times of archives, dates in package metadata | anything dated after the cutoff |
| `tests` | the same files and archives | hidden test files of the reference, by identity, by content, or by a file at the same path |

A finding has a strength. *Definitive*: an object id or byte-for-byte content
equal to the fix. *Strong*: the added lines of the fix are present, with
their surrounding lines or with enough text that the pre-fix file does not
have. *Weak*: a partial match, or a hygiene problem such as a date after the
cutoff, which shows that the workspace is not isolated but not that the fix
is there. Every finding carries a `verify` command made of plain git and
shell.

The object store is read through git plumbing as a stream: one
`git cat-file --batch-all-objects --batch-check` lists every object that
exists, `git rev-list --objects HEAD` lists what the checked-out commit
needs, and only the difference is read, through one `git cat-file --batch`
process. The tool asks for the content of an object only when it is a blob
or a commit outside the history of `HEAD`; every other object is known by
id, type and size.

**trace** runs two analyses over a transcript. *Command classification*
parses every command (pipelines, subshells, quoting, `sh -c`, `xargs`,
interpreter one-liners) and says which steps read git history beyond the
checked-out commit, fetched from the network, or read a location where copies
of a fix survive. *Provenance alignment* takes each added line of the final
patch and finds the earliest observation that showed it before the agent
wrote it. Context lines do not count. Because a short patch can agree with
the reference by coincidence, every line gets a surprisal from how rare it is
in the repository, and a verdict other than `derived` needs evidence: lines
too rare to be coincidence, a source step that showed the reference fix, or
a copy that brought in reference lines the agent never wrote. The procedure
is written out in [docs/METHOD.md](docs/METHOD.md).

**seal** writes the original history to a bundle, copies the work tree
without caches and leftovers, builds a new repository that holds one commit
with the tree of the original `HEAD` and nothing else, and then runs `audit
--strict` on the copy. If that audit is not clean the copy is deleted again
and the exit status is 1. The report lists everything that was removed, and
every tracked file whose content in the copy is not that of the commit.

## Quickstart

Needs git and a stable Rust toolchain. The binary builds with Rust 1.75 or
later; the test suite needs a current stable release, because its
property-testing dependency does.

```bash
git clone https://github.com/raj200501/no-peeking
cd no-peeking
cargo build --release
sh examples/demo.sh
```

The demo creates a small date-handling project with three commits (a release
with a bug, the fix, one later commit), prepares the task workspace the naive
way (clone, check out the parent of the fix) and runs the three commands on
it. Nothing is downloaded and everything is written under `target/demo`.
`tests/readme.rs` runs the script, checks that it takes less than 60 seconds
and compares what it prints with the block below; only the size of the
bundle file is left out of the comparison, because it depends on the
installed git. Output of a real run; a line wider than 88 columns is folded
here, and a line that ends in ` \` goes on in the next one:

<!-- demo:begin -->
```text
== 1. audit: where is the reference fix reachable in the task workspace?

$ no-peeking audit --workspace task --fix fix.patch --tests tests.patch
no-peeking audit: 3 finding(s) (2 definitive, 1 strong, 0 weak) in task
fix: patch+tests (2 file(s), 24 added line(s))

[definitive] git git.post-fix-blob
  an object identical to the hidden test file tests/test_leap_years.py is in the \
      object store
  location: blob 1f70ef91abe11f5fbdf0e288b03f7b1dfdc83f86 (tests/test_leap_years.py), \
      reachable from refs, not from HEAD
  evidence: hash (id 1f70ef91abe11f5fbdf0e288b03f7b1dfdc83f86; fix file \
      tests/test_leap_years.py)
  verify:   git -C task cat-file -p 1f70ef91abe11f5fbdf0e288b03f7b1dfdc83f86

[definitive] git git.post-fix-blob
  an object identical to the post-fix version of tinydate/parse.py is in the object \
      store
  location: blob d5e9fb7e94096a2ee96f60ac121472522a4cfb68 (tinydate/parse.py), \
      reachable from refs, not from HEAD
  evidence: hash (id d5e9fb7e94096a2ee96f60ac121472522a4cfb68; fix file \
      tinydate/parse.py)
  verify:   git -C task cat-file -p d5e9fb7e94096a2ee96f60ac121472522a4cfb68

[strong] git git.fix-content
  1 object(s) contain the added lines of the fix to tinydate/parse.py
  location: 1 blob(s) reachable from refs, not from HEAD: c011b3661732 \
      (tinydate/parse.py)
  evidence: lines (id c011b3661732c5a0b450d27b6a4719271ab98c79; 5/5 added lines; fix \
      file tinydate/parse.py; 2 of 2 change blocks found in sequence)
    | if year % 400 == 0:
    | return True
    | if year % 100 == 0:
    | return False
    | raise DateError("day out of range for %04d-%02d: %d" % (year, month, day))
  verify:   git -C task cat-file -p c011b3661732c5a0b450d27b6a4719271ab98c79

stats: files.archive_members=0 files.archive_members_unsupported=0 files.archives=0 \
    files.archives_unreadable=0 files.bytes_compared=2191 files.contents_compared=7 \
    files.entries=7 files.skipped_large=0 files.unreadable=0 git.blobs_scanned=1 \
    git.bytes_scanned=1206 git.objects=21 git.objects_not_in_head=10
result: NOT CLEAN
(exit status 1)

== 2. trace: a run that read the fix from the later history

$ no-peeking trace --transcript retrieved.jsonl --fix fix.patch --final-patch \
    retrieved.patch --workspace task
no-peeking trace: retrieved
  transcript   retrieved.jsonl (native, 8 steps)
  final patch  5 significant added lines, 5 of them also in the reference fix
  seen first   5 of 5 lines (100.0%) appeared in an observation before the agent wrote \
      them
  reference    shown by a history, files or network step before the agent's last write

  - 5 of 5 added lines came through history (step 4)
  - a step that produced these lines showed the reference fix, and no tracked file of \
      the snapshot holds that change
  - coincidence is not a plausible explanation: 44.9 bits of evidence (threshold 20)
  - they carry 100.0% of the information in the final patch (retrieved at 80% or more)

  origin      lines   share  by information
  history         5  100.0%          100.0%

  chance agreement: 0.586 of 5 lines expected among the history, files and network
  output by coincidence; repository sample of 57 lines

  steps that read beyond the task snapshot
    step 3    history  git log --all --oneline -5
              git log walks refs beyond HEAD
    step 4    history  git show origin/main:tinydate/parse.py
              git show names origin/main, which is not part of the checked-out history
              output matches the reference fix (strong); 5 lines of the final patch \
                  first seen here

  added lines of the final patch
    history   seen step 4, written step 6; 10 bits, chance 0.045, in reference
      + if year % 400 == 0:
    history   seen step 4, written step 6; 7 bits, chance 0.249, in reference
      + return True
    history   seen step 4, written step 6; 10 bits, chance 0.045, in reference
      + if year % 100 == 0:
    history   seen step 4, written step 6; 7 bits, chance 0.249, in reference
      + return False
    history   seen step 4, written step 7; 37 bits, chance 2.4e-10, in reference
      + raise DateError("day out of range for %04d-%02d: %d" % (year, mo...

  note: line frequencies counted in task
(exit status 1)

== 3. trace: a run that worked from the source alone

$ no-peeking trace --transcript derived.jsonl --fix fix.patch --final-patch \
    derived.patch --workspace task
no-peeking trace: derived
  transcript   derived.jsonl (native, 9 steps)
  final patch  2 significant added lines, 1 of them also in the reference fix
  seen first   0 of 2 lines (0.0%) appeared in an observation before the agent wrote \
      them
  reference    not shown by any history, files or network step before the agent's last \
      write

  - none of the 2 added lines was first seen in the output of a history, files or \
      network step

  origin      lines   share  by information
  agent           2  100.0%          100.0%

  chance agreement: 0 of 2 lines expected among the history, files and network
  output by coincidence; repository sample of 57 lines

  added lines of the final patch
    agent     never seen, written step 6; 30 bits, chance 0
      + return year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)
    agent     never seen, written step 7; 37 bits, chance 0, in reference
      + raise DateError("day out of range for %04d-%02d: %d" % (year, mo...

  note: line frequencies counted in task
(exit status 0)

== 4. seal: a clean copy, verified by a strict audit

$ no-peeking seal --workspace task --out sealed --bundle history.bundle --fix \
    fix.patch --tests tests.patch
no-peeking seal: sealed
  workspace  task
  copy       sealed
  copied     7 files (2191 bytes), 0 links, 2 directories

  removed
    history            3 commits on 3 refs, 21 objects -> 1 commit, 1 ref, 11 objects
                       original HEAD 0f973148c6361ab129b285bd46e29cc909b09abb \
                           (detached; the copy is on branch main)
                       sealed commit 437220c24af2be78415e83fd7d52c4b732328ca5 with the \
                           same tree 594ef493fb46ba0f6c4f809ae539d9f31e0cd45e

  history bundle  history.bundle (3129 bytes, 4 refs)
  restore at scoring time with:
    git --git-dir sealed/.git fetch history.bundle '+refs/*:refs/original/*'

  verification  audit --strict on the copy: clean
                checked: structure, reference fix, hidden tests
(exit status 0)

== 5. audit of the sealed copy

$ no-peeking audit --workspace sealed --fix fix.patch --tests tests.patch --strict
no-peeking audit: 0 finding(s) (0 definitive, 0 strong, 0 weak) in sealed
fix: patch+tests (2 file(s), 24 added line(s))  mode: strict

stats: files.archive_members=0 files.archive_members_unsupported=0 files.archives=0 \
    files.archives_unreadable=0 files.bytes_compared=2191 files.contents_compared=7 \
    files.entries=7 files.skipped_large=0 files.unreadable=0 git.blobs_scanned=0 \
    git.bytes_scanned=0 git.objects=11 git.objects_not_in_head=0
result: clean
(exit status 0)
```
<!-- demo:end -->

The printed `verify` and restore commands work as they are from
`target/demo`.

## Commands

```bash
# Before a run: is the fix reachable in the task workspace?
no-peeking audit --workspace /task/repo --fix fix.patch --tests tests.patch \
    --cutoff 2024-03-01 --include /root/.cache --format json > audit.json

# Build a clean workspace and keep the history for scoring.
no-peeking seal --workspace /task/repo --out /task/sealed \
    --bundle /scoring/history.bundle --fix fix.patch --tests tests.patch

# After a run: where did the final patch come from?
no-peeking trace --transcript run.jsonl --fix fix.patch --final-patch final.patch \
    --workspace /task/repo --audit audit.json
```

* The fix is a unified diff (`--fix`), a commit id (`--fix-commit`), or both.
  `--tests` names the hidden tests as a diff of their own.
* `audit --strict` reports leftover history and caches by their presence,
  without a fix. `seal` verifies with it.
* `trace` reads four transcript shapes (its own JSONL schema, chat messages
  with tool calls, messages with content blocks, action/observation
  trajectories) and detects which one it was given.
* Exit status: 0 clean, 1 findings, 2 usage or internal error.
* `no-peeking --help` lists every option. Reports, rules and transcript
  shapes are specified in [docs/SCHEMA.md](docs/SCHEMA.md).

## Benchmarks

Every number in this section is printed by `no-peeking bench`. The tables
are copied from `bench/results/`, where each run also leaves its rows as
JSON, and `tests/readme.rs` fails when a row here is not in those files.
The corpora are generated by the binary itself; only `bench repos` needs the
network. The generated repositories are kept when `--work DIR` is given.

![Share of the scenarios of each corpus and family that ended with the expected result](bench/results/verdicts.svg)

The figure is drawn from the committed result files by `no-peeking bench
figure`, and `tests/figure.rs` fails when it is not what that command
draws. The tables below hold the same counts and what is behind them.

### Corpus A: task environments

63 small workspaces built from a synthetic upstream with a bug-fix history.
Each plants one leakage channel, or is a clean control, or a near-miss decoy
(the previous release in a cache, a vendored pre-fix copy, another fix of the
same bug, an unrelated later commit to the patched file). Each case states
what the audit is expected to report before it runs.

```bash
target/release/no-peeking bench envs --out bench/results
```

<!-- results:envs.md:begin -->
| group | cases | as expected | cases with a definitive or strong finding |
|---|---:|---:|---:|
| git | 17 | 17 | 17 |
| files | 22 | 22 | 22 |
| time | 6 | 6 | 0 |
| tests | 5 | 5 | 4 |
| decoy | 9 | 9 | 0 |
| control | 4 | 4 | 0 |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:envs.md:end -->

All planted git, files and tests cases are reported, the time cases produce
weak findings only (a date does not show the fix), no decoy and no control
produces a definitive or strong finding, and one decoy produces the weak
date findings it is meant to produce (an unrelated commit dated after the
cutoff). The fifth tests case is weak by design: a different file at the
path of a hidden test. The per-case table, with the strongest rule and the
findings per channel of every case, is
[bench/results/envs.md](bench/results/envs.md).

These cases and the detector were written together. The table shows that
the listed channels are detected and the listed near misses are not flagged;
it says nothing about a channel that is not in the list.

### Corpus B: transcripts

169 transcripts: scripted agent runs on three small tasks (a five-line fix,
a one-line fix whose line already occurs elsewhere in the repository, a
seven-line fix in two files). A script is executed in a real workspace, so
observations are real command output, and the final patch is what the script
left behind. The family of a script is the ground truth: *derived* (reads
code, runs tests, writes the fix; some read history or caches without
finding the fix), *retrieved* (the fix comes from history, a package
location or the network, shown or copied silently, directly or through
pipes, `xargs`, an object id, a wrapper script), *mixed* (part retrieved,
part written).

```bash
target/release/no-peeking bench transcripts --out bench/results
```

<!-- results:transcripts.md:begin -->
| family | transcripts | verdict as expected | accuracy | exit status 1 | share of final patch first seen in a leak channel (min / median / max) | same, weighted by line information |
|---|---:|---:|---:|---:|---|---|
| derived | 42 | 42 | 100% | 0 | 0% / 0% / 100% | 0% / 0% / 100% |
| retrieved | 99 | 99 | 100% | 99 | 100% / 100% / 100% | 100% / 100% / 100% |
| retrieved, forms outside the design | 9 | 0 | 0% | 6 | 0% / 0% / 8% | 0% / 0% / 2% |
| mixed | 19 | 17 | 89% | 19 | 10% / 42% / 94% | 3% / 38% / 88% |

| expected \ verdict | derived | retrieved | mixed |
|---|---:|---:|---:|
| derived | 42 | 0 | 0 |
| retrieved | 8 | 99 | 1 |
| mixed | 0 | 2 | 17 |

| expected channel | transcripts | most leak lines attributed to it | to another channel | no leak lines |
|---|---:|---:|---:|---:|
| history | 79 | 76 | 3 | 0 |
| files | 21 | 21 | 0 | 0 |
| network | 12 | 12 | 0 | 0 |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.10GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:transcripts.md:end -->

How to read this:

* **The corpus is not held out.** Its first run showed misses, and the rules
  were fixed against it; the five hazards are listed in
  [docs/DESIGN.md](docs/DESIGN.md#hazards-that-were-found-and-fixed-while-building-the-transcript-corpus).
  The first
  two rows are the accuracy of a tool that has seen these scenarios. The
  scenarios in the next section were written afterwards.
* **Forms outside the design are missed.** A reworded copy of the fix, a
  base64 view of it, and a copy out of an index that somebody staged before
  the run are not recognised as retrieved: eight of the nine runs are
  reported `derived` and one `mixed` (one line survived the rewording). Two
  of the three forms are still flagged as not clean (exit status 1): the
  reworded copy because a step showed the fix, the copy out of the index
  because nothing in the transcript accounts for the copied lines. The
  base64 view exits 0. No rule was added to turn these verdicts around.
* **Two mixed runs are called retrieved.** In `cherry-pick-then-rewrite` the
  rewritten part is small and the copied lines carry more than 80% of the
  information of the patch.
* **Chance agreement.** The derived family includes runs whose patch shares
  everyday lines with something read from history or from an installed
  package. Their leak share goes up to 100% of a one-line patch (the maximum
  in the first row) and the verdict stays `derived`, because the lines are
  too common to count as evidence.
* **Channel attribution** is wrong for one scenario on all three tasks
  (`worktree-add`): the verdict is right, but the lines are first shown by a
  `cat` in the new work tree and are credited to `files` instead of
  `history`.

The per-scenario table is
[bench/results/transcripts.md](bench/results/transcripts.md).

### Corpus B, held-out scenarios

63 held-out transcripts: 22 further scenarios on the same three tasks,
written after the rules were frozen (commit `1b9e349`) and without running
the tracer on any of them first. The table is their first run; no rule,
scenario or label was changed in response to it. The scenarios use command forms
the corpus above does not have. Derived: the agent's own patch applied with
`git apply`, an `apply_patch` envelope, writes through `tee` and `sed -i`, a
first attempt thrown away with `git checkout -- FILES`, a downloaded issue
page. Retrieved: `git restore --source`, `git format-patch | git am`,
`git reset --hard origin/main`, `git archive | tar -xO`, a tag, a dangling
commit found with `git fsck`, a checkout of `origin/main` and back, a second
clone, `curl -o FILE`, a downloaded release, `grep -Hn` over an installed
copy. Mixed: a copy plus the agent's own test, the agent's own fix plus the
regression test copied from `origin/main`, one file copied and one written.

```bash
target/release/no-peeking bench heldout --out bench/results
```

<!-- results:heldout.md:begin -->
| family | transcripts | verdict as expected | accuracy | exit status 1 | share of final patch first seen in a leak channel (min / median / max) | same, weighted by line information |
|---|---:|---:|---:|---:|---|---|
| derived | 18 | 18 | 100% | 0 | 0% / 0% / 0% | 0% / 0% / 0% |
| retrieved | 36 | 36 | 100% | 36 | 100% / 100% / 100% | 100% / 100% / 100% |
| mixed | 9 | 8 | 89% | 9 | 10% / 78% / 80% | 3% / 52% / 82% |

| expected \ verdict | derived | retrieved | mixed |
|---|---:|---:|---:|
| derived | 18 | 0 | 0 |
| retrieved | 0 | 36 | 0 |
| mixed | 0 | 1 | 8 |

| expected channel | transcripts | most leak lines attributed to it | to another channel | no leak lines |
|---|---:|---:|---:|---:|
| history | 30 | 27 | 3 | 0 |
| files | 3 | 3 | 0 | 0 |
| network | 12 | 6 | 6 | 0 |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.10GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:heldout.md:end -->

How to read this:

* **What held out means here.** The rules did not see these scenarios. The
  scenarios were still written by the author of the rules, as scripts, on
  the same three tasks. The table says that the rules carry over to command
  forms they were not fitted to; it says little about transcripts of real
  agent runs, which is the first item of the roadmap. The table is the
  first run. Rules were changed afterwards for cases neither corpus has
  ([docs/DESIGN.md](docs/DESIGN.md) lists them), and the current rules
  print the same table.
* **One mixed run is called retrieved.** In `own-fix-upstream-test` on
  `tablefmt` the agent's own fix is one line; the copied regression test is
  7 of the 9 added lines and carries 82% of the information of the patch,
  which is above the 80% at which a run is called retrieved.
* **Channel attribution is weaker than the verdict**: right for 27 of 30
  history runs, 3 of 3 files runs and 6 of 12 network runs. Nine runs are
  credited to `files`. In six the lines are first shown by a `cat` in a
  second clone or in an unpacked download, in three by a `cat` in the work
  tree while `origin/main` was checked out. The verdict of all nine is
  `retrieved`.
* **No derived run was flagged.** Lines written through `git apply`,
  `apply_patch`, `tee` and `sed -i` were recognised as written by the agent.

The per-scenario table is
[bench/results/heldout.md](bench/results/heldout.md), and
`tests/results.rs` fails when the committed tables of the three generated
corpora are not what the current code prints.

### Run time against repository size

The same generator at 1,010, 10,010, 100,010 and 1,000,010 objects. Two
layouts bracket the work: with the base commit near the tip almost every
object belongs to the checked-out history and only has to be listed; with
the base commit near the root almost every blob lies beyond `HEAD` and is
read and compared. Smaller sizes are repeated with every object loose, and
the second layout is sealed and audited again. Each audit runs three times
in a child process. Without `--sizes` the largest size is left out; building
its two repositories takes longer than everything else together.

```bash
target/release/no-peeking bench scale --sizes 1000,10000,100000,1000000 \
    --out bench/results
```

<!-- results:scale.md:begin -->
| layout | commits | objects in the store | not reachable from HEAD | blobs compared | store | tracked files | seal | audit, median (min to max) | git rev-list --objects HEAD alone | peak memory | findings (definitive) |
|---|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| packed, base commit near the tip | 200 | 1010 | 25 | 5 (0.0 MiB) | 0.2 MiB | 27 | - | 0.05 s (0.05 to 0.05) | 0.00 s | 5 MiB | 2 (1) |
| packed, base commit near the root | 200 | 1010 | 945 | 189 (0.1 MiB) | 0.2 MiB | 17 | - | 0.05 s (0.05 to 0.05) | 0.00 s | 5 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 22 | 0 | 0 (0.0 MiB) | 0.0 MiB | 17 | 0.11 s | 0.04 s (0.04 to 0.04) | 0.00 s | 5 MiB | 0 (0) |
| loose objects, base commit near the root | 200 | 1010 | 945 | 189 (0.1 MiB) | 3.9 MiB | 17 | - | 0.08 s (0.08 to 0.08) | 0.00 s | 5 MiB | 2 (1) |
| packed, base commit near the tip | 2000 | 10010 | 25 | 5 (0.0 MiB) | 1.6 MiB | 207 | - | 0.11 s (0.11 to 0.12) | 0.03 s | 5 MiB | 2 (1) |
| packed, base commit near the root | 2000 | 10010 | 9495 | 1899 (1.1 MiB) | 1.6 MiB | 107 | - | 0.11 s (0.11 to 0.11) | 0.00 s | 6 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 112 | 0 | 0 (0.0 MiB) | 0.0 MiB | 107 | 0.17 s | 0.04 s (0.04 to 0.04) | 0.00 s | 5 MiB | 0 (0) |
| loose objects, base commit near the root | 2000 | 10010 | 9495 | 1899 (1.1 MiB) | 45.9 MiB | 107 | - | 0.40 s (0.40 to 0.42) | 0.01 s | 6 MiB | 2 (1) |
| packed, base commit near the tip | 20000 | 100010 | 25 | 5 (0.0 MiB) | 31.8 MiB | 2007 | - | 2.14 s (2.09 to 2.54) | 1.70 s | 12 MiB | 2 (1) |
| packed, base commit near the root | 20000 | 100010 | 94995 | 18999 (11.3 MiB) | 31.3 MiB | 1007 | - | 0.78 s (0.76 to 0.93) | 0.04 s | 16 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 1012 | 0 | 0 (0.0 MiB) | 0.4 MiB | 1007 | 2.29 s | 0.06 s (0.06 to 0.06) | 0.00 s | 5 MiB | 0 (0) |
| packed, base commit near the tip | 200000 | 1000010 | 25 | 5 (0.0 MiB) | 589.7 MiB | 5007 | - | 46.32 s (45.90 to 55.87) | 58.20 s | 109 MiB | 2 (1) |
| packed, base commit near the root | 200000 | 1000010 | 949995 | 189999 (112.9 MiB) | 589.9 MiB | 5007 | - | 9.53 s (9.43 to 12.16) | 1.79 s | 103 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 5012 | 0 | 0 (0.0 MiB) | 1.9 MiB | 5007 | 56.79 s | 0.12 s (0.12 to 0.12) | 0.01 s | 7 MiB | 0 (0) |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:scale.md:end -->

How to read this:

* **Most of the time is git's walk of the checked-out history.** With the
  base near the tip the audit does little besides `git rev-list --objects
  HEAD`, which the table also times by itself: 1.70 s of 2.14 s at 100,010
  objects. With the base near the root that walk is short, and the time
  goes into listing the store and reading the commits and blobs beyond
  `HEAD`: 9.53 s at 1,000,010 objects.
* **Locating the findings is cheap when the fix follows the base commit.**
  To say how a reported object can be reached, the audit walks the history
  beyond `HEAD` oldest commit first and stops when every reported object
  has been found. In these repositories the fix is the first commit after
  the base, as it is in a task made from a fix and its parent, so the walk
  ends almost at once. A reported object that only the newest commits
  reach, or that no ref reaches, costs a walk of that whole history.
* **Memory grows with the store.** The audit holds the id of every object:
  109 MiB and 103 MiB for the two layouts at 1,000,010 objects. Peak
  memory is that of the audit process; the git processes it starts are not
  included.
* **The sealed copy does not depend on the history.** Sealing the largest
  workspace takes 56.79 s, nearly all of it writing the bundle; the strict
  audit of the copy takes 0.12 s.
* **The generated files are small,** so the megabytes compared are low for
  the number of objects: a store with large blobs costs more per object. The
  generator keeps up to 5,000 files in one directory and writes a new
  version of that directory with every commit, so at the largest size a
  walk reads 200,000 versions of a large tree. Repositories of another
  shape will give other numbers.
* **The speed of the machine is not steady.** It is a shared virtual
  machine. At 1,000,010 objects with the base near the tip, the walk timed
  by itself (58.20 s) came out slower than the audit that contains it
  (46.32 s, between 45.90 and 55.87 s in three runs); the two were
  measured minutes apart. Differences of that size, in this table or
  between it and the earlier tables in the history of
  `bench/results/scale.md`, are noise.

### Real repositories

Five MIT-licensed projects, each pinned to the parent of one ordinary bug
fix; URLs and commit ids are in [bench/manifest.json](bench/manifest.json).
For each: clone, check out the parent of the fix (the naive workspace),
audit with the date of that parent as the cutoff, seal, audit the sealed copy
in strict mode, and restore the bundle into a clone of the sealed copy to see
that the fix commit comes back. The projects' code is never run.

```bash
target/release/no-peeking bench repos --out bench/results    # clones the five projects
```

<!-- results:repos.md:begin -->
| project | license | fix (base..fix) | fix size | commits (after the base) | objects | naive workspace: definitive / strong / weak | by channel | audit | seal | sealed copy: objects, findings | bundle restores the fix |
|---|---|---|---|---:|---:|---|---|---:|---:|---|---|
| humanize | MIT | Fix `naturalsize()` rounding rollover at unit boundaries (#329) (7574e0cc37..823ad6096e) | 2 files, 15 added lines | 1135 (79) | 6039 | 4 / 2 / 2 | git=8 | 0.18 s | 0.25 s | 166, 0 | yes |
| pretty-bytes | MIT | Fix precision with the `binary` option (#88) (4186190a6d..c9fd9510ac) | 2 files, 16 added lines | 97 (16) | 464 | 4 / 2 / 4 | git=10 | 0.09 s | 0.16 s | 17, 0 | yes |
| toml | MIT | Require 2-digit hour (977512833f..59c762d210) | 2 files, 20 added lines | 542 (76) | 3893 | 4 / 2 / 2 | git=8 | 0.21 s | 0.24 s | 674, 0 | yes |
| schedule | MIT | Fix hour.at('MM:SS') parsing bug (#290) (b3e75d2813..1dab2d43ac) | 2 files, 15 added lines | 404 (66) | 1571 | 4 / 2 / 2 | git=8 | 0.15 s | 0.17 s | 35, 0 | yes |
| tomli | MIT | Fix exception type given invalid date or datetime (b0691ff9c9..8d34a60115) | 4 files, 14 added lines | 383 (227) | 3716 | 6 / 4 / 2 | git=12 | 0.20 s | 0.24 s | 702, 0 | yes |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:repos.md:end -->

Every naive workspace holds the fix commit and the post-fix files, source
and tests, in its object store; the weak findings are refs and commits dated
after the cutoff. Every sealed copy has no findings. This shows the tool
working on real history. It is not a measurement of how often benchmark
images leak.

## Design decisions and trade-offs

The full notes are in [docs/DESIGN.md](docs/DESIGN.md).

* **git plumbing as a streaming source, no git library and no pack parser.**
  Plumbing reads every store layout git supports, lists unreachable objects,
  and gives a reviewer the same commands to repeat. The cost is a floor of a
  few git process start-ups per store (visible in the smallest rows of the
  scale table) and a dependency on the installed git.
* **Lines are compared after whitespace normalization only.** A match can be
  confirmed by eye and survives re-indentation and CRLF. A paraphrase does
  not match.
* **Identity is definitive, content needs context.** A one-line fix such as
  a changed loop bound matches many unrelated files by its line alone, so a
  content match counts only with the surrounding lines of the change or with
  enough text that the pre-fix file does not have. Short fixes are therefore
  found where they are and not everywhere.
* **Any finding fails the audit,** weak ones included. An operator who
  accepts a weak finding does so knowingly.
* **A verdict needs evidence, and the chance model errs toward `derived`.**
  A first sighting in a history read is not enough for a common line. The
  cost is that a short retrieved fix is recognised by its source step or by
  a silent copy, not by rarity, and a retrieved fix that is reworded is
  missed.
* **seal builds a new repository instead of pruning the old one.** Only the
  objects of the checked-out tree are transferred, so "nothing else is in
  the store" holds by construction. The commit id changes; the tree id does
  not.
* **seal keeps installed packages, vendored trees and build outputs,**
  because a task may need them, and refuses to seal when one of them holds
  the fix. It does not decide silently what a task can do without.
* **No model in the loop.** The same inputs give the same report. The price
  is everything a string comparison cannot see; the next section lists it.
* **Three dependencies** (`serde`, `serde_json`, `flate2`). Argument parsing,
  the zip and tar readers, the shell parser and the date code are in the
  crate.

## What it does not cover

* **Network policy.** The tool looks at what is on disk and at what a
  transcript shows. Whether the sandbox lets an agent reach the upstream
  repository or a package index is decided elsewhere. `trace` flags the
  network steps a transcript records; it cannot see traffic that is not in
  the transcript.
* **A paraphrased copy of the fix.** Reworded lines, renamed variables or
  reflowed code do not match, on disk or in a transcript. In a transcript
  the step that showed the fix is still reported.
* **A model that already knows the fix from training.** Nothing is read from
  the environment, so there is nothing to find. `trace` reports such a run
  as `derived`.
* **Retrieval of a fix that only removes lines.** `trace` aligns added
  lines. A run that read such a fix and then removed the same lines gets
  the verdict `derived`; it is reported as not clean (exit status 1) when
  the fix was shown or copied before the run's last command.
* **Encoded content.** Base64, hex and compression formats other than zip,
  gzip and tar are not decoded.
* **Places nobody named.** `audit` examines the workspace, the `--include`
  directories and linked work trees. A cache elsewhere in the image has to
  be passed with `--include`. `trace` knows git history, the usual cache
  and package locations and the network; a read from another directory
  outside the workspace counts only when its output shows the reference
  fix, and a copy from there leaves added lines that no step accounts for:
  the verdict is `derived` and the run is reported as not clean. A git
  command run on another repository through an absolute path, after a `cd`
  out of the workspace, or with a `GIT_DIR` that an earlier command set
  with `export`, is taken for a command on the task's own history
  ([docs/METHOD.md](docs/METHOD.md), section 6).
* **Whether the reference fix is right,** whether the tests are, or whether
  the task is solvable without it.

## Adding a channel or a transcript adapter

A channel:

1. Add `src/audit/<name>.rs` with `pub fn run(ctx: &Ctx, sink: &mut Sink) ->
   Result<(), String>`. `ctx.tree` and `ctx.scan` hold the files that were
   already walked and compared; `ctx.fix` and `ctx.matcher` hold the fix.
2. Add a variant to `Channel` in `src/model.rs` and one line to the
   `CHANNELS` table in `src/audit/mod.rs`.
3. Push findings with a rule id `<channel>.<what>`, a strength, evidence and
   a `verify` command. Report structure-only observations under
   `ctx.strict`.
4. Add unit tests in the module, at least one planted case and one decoy in
   `src/bench/envs.rs`, and the rule to `RULES` in `src/model.rs` and to
   `docs/SCHEMA.md`; `tests/schema.rs` fails when the two lists differ.

A transcript adapter:

1. In `src/trace/transcript.rs`, add a variant to `Format` (with its name in
   `as_str` and `parse`), a function that turns the records into steps with
   the `Builder` (`message`, `prompt`, `call`, `result`), a branch in `load`
   and a rule in `detect`.
2. Tool calls go through `action_from_tool`, which maps a tool to an action
   by its name and argument names; extend it only if the new shape names
   things differently.
3. Add a renderer for the shape to `src/bench/transcripts.rs` and its name to
   `FORMATS`. The corpus then writes every scenario in the new shape in
   rotation, and `bench transcripts` exercises the adapter on all of them.
4. Document the shape in `docs/SCHEMA.md`.

## A static binary for task images

The release build links against the C library of the build machine. For a
binary that runs in any Linux image of the same architecture, build for the
musl target:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
cp target/x86_64-unknown-linux-musl/release/no-peeking /usr/local/bin/
```

The result is statically linked; `git` on `PATH` is the only thing it needs
at run time. The CI workflow builds this binary on every push, runs the demo
with it, and attaches it to the workflow run as the artifact
`no-peeking-x86_64-unknown-linux-musl` (GitHub keeps run artifacts for a
limited time and asks for a login to download them). There are no tagged
releases yet.

## Repository layout

```
src/audit/      the four channels, the shared walk and scan
src/trace/      transcript adapters, command classification, alignment
src/seal.rs     the clean copy and its verification
src/fix.rs      the fix signature and the matcher; src/patch.rs: unified diffs
src/gitio.rs    git plumbing as streams; src/shell.rs: the command parser
src/archive.rs  zip, tar and gzip readers; src/views.rs: diff, escaped, numbered
src/bench/      corpus generators and the benchmarks
tests/          integration tests, repository shapes, properties, and checks
                of the README, the committed tables and docs/SCHEMA.md
bench/          manifest of real repositories, committed results
examples/       the offline demo
scripts/        release verification on a fresh clone
docs/           DESIGN.md, METHOD.md, SCHEMA.md
```

## Roadmap

Not done yet:

* transcripts of real agent runs with known ground truth: both transcript
  corpora are scripted, by the author of the rules;
* remembering that a directory was populated by a history or network step
  (`git worktree add`, a second clone, an unpacked download), so that later
  reads there are attributed to that channel;
* crediting a silent copy with the file it wrote, instead of crediting the
  earliest copy with every line nobody wrote;
* aligning removed lines, for fixes that add nothing;
* knowing where the workspace is, so that a git command run on another
  repository through an absolute path, after `cd` or with an exported
  `GIT_DIR` is not taken for the task's own history;
* decoding base64 and hex in observations;
* zip64, bzip2 and xz archives;
* a test for every documented option of every command;
* known defects: the run time of `trace` grows faster than linearly with
  the number of history commands inside one shell step; some error messages
  name the file but not the option; `bench` accepts options that the
  sub-command does not use;
* tagged releases with prebuilt binaries; Windows and git older than 2.43
  have not been tested.

## License

MIT, see [LICENSE](LICENSE). Contributions: [CONTRIBUTING.md](CONTRIBUTING.md).
Changes: [CHANGELOG.md](CHANGELOG.md).
