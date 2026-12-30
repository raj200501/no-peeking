# Design notes

This file records the engineering decisions behind no-peeking and the reasons
for them, in the order they were made. Where a decision was the conservative
one of several, that is said.

## Scope and stack

* **Rust, one binary, git on PATH.** The tool is meant to be copied into a
  task image. The only runtime requirement is the `git` executable, which
  every task image that has a repository already carries.
* **Dependencies:** `serde` and `serde_json` for the JSON reports and
  transcripts. Test-only: `proptest`. Argument parsing, date handling, the
  directory walker and temporary directories are written in the crate; each is
  under 150 lines and removing four dependencies was judged worth that.
* **No git library.** Object stores come in many shapes (loose objects, packs,
  multi-pack indexes, alternates, SHA-256 repositories, partial clones). git
  plumbing reads all of them and its output formats are stable. See "Reading
  the object store" below.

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
   version of the file (`HEAD:path`); the result is hashed with
   `git hash-object`, so the id is right for SHA-1 and SHA-256 repositories
   alike. Application is exact: a hunk is placed where its old side matches,
   never with fuzz. If the patch only applies after ignoring trailing
   whitespace, the bytes are not trusted for identity. A full id on the patch
   `index` line is used directly; an abbreviated one is used as a prefix and
   reported as strong, not definitive.
2. **Added lines.** The unique significant added lines, normalized. A line is
   *novel* when it does not occur in the pre-fix file.
3. **Change blocks.** For each run of changed lines: the nearest non-blank
   context line before, the added lines, the nearest non-blank context line
   after. A block found contiguously in a candidate ties the added lines to
   their surroundings. Blocks that already occur in the pre-fix file are
   dropped. Deletion-only changes still produce a block (the two context lines
   that become adjacent).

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
`short_common_line_needs_its_context` pins this behaviour.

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

Only when something was found are four more walks run to say how the object is
reachable, each excluding what the previous ones cover: `rev-list --all`
(refs, including stash, remote-tracking refs, tags, packed-refs entries and the
HEADs of linked worktrees), `--reflog`, the ids in pseudo-ref files
(FETCH_HEAD, ORIG_HEAD, MERGE_HEAD, ...), and `--indexed-objects`. An object
in none of them is unreachable. For unreachable hits, `git fsck
--connectivity-only --no-reflogs` is run and its dangling tips are quoted in a
note, as a second mechanism the reviewer can repeat.

Why plumbing as a streaming source rather than parsing packs:

* It scales by construction. Memory is two id sets (33 bytes per object) plus
  one object at a time; no object is inflated unless it is a foreign blob or
  commit. The inventory of a 100k-object store is one process and one pass.
* It is complete. `--batch-all-objects` includes objects that no walk from any
  ref reaches, which is exactly the population a leak hides in.
* It is checkable. Every finding carries a `verify` command made of the same
  plumbing, so a reviewer repeats the observation without the tool.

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
  code, once per distinct common directory.
* **Bundle files** are fetched into a scratch bare repository (with the
  workspace store as a temporary alternate so that thin bundles resolve) and
  that store is audited with the same code. If a bundle cannot be unpacked,
  only its head list is compared with the fix commit, and a note says so.

Grouping: content matches are grouped by fix file, reachability class and
strength. A file that keeps the fix through 500 later commits is one finding
with a count and three example ids, not 500 findings.

Known limits of the git channel, stated plainly:

* The content scan covers foreign blobs only. A fix that was applied and
  reverted inside the checked-out history is caught by identity, not by
  content.
* Reflogs are attributed as a class ("reachable only from reflogs"), not to
  the individual entry.
* Stray pack files outside `.git/objects/pack` are not opened.

## Dates

`--cutoff` accepts `YYYY-MM-DD` (meaning the end of that UTC day, so that a
date-only cutoff does not flag things dated on the day itself), ISO 8601 with
an offset, or `@unix-seconds`. Date findings are always **weak**: a ref or
commit dated after the cutoff shows the workspace is not isolated in time, not
that the fix is present. The corpus has a decoy for exactly this distinction.

## Strict mode

`audit --strict` reports structure, not content: any object outside the
history of HEAD, more than one commit of history, extra refs, pseudo-refs,
reflogs that mention other commits, alternates, shallow files, bundles, nested
repositories. It needs no fix. `seal` verifies its output in this mode.
Strict findings are weak by definition.

## Exit codes

0 clean, 1 at least one finding of any strength, 2 usage or internal error.
A weak finding still returns 1: the conservative reading of "clean" is
"nothing to look at".

## Evaluation validity

* The corpus generator (`src/bench/fixture.rs`, `src/bench/envs.rs`) writes
  the upstream history through `git fast-import` with fixed dates and
  identities, so object ids are reproducible, and it plants each leak with git
  and file-system operations only. It never calls the audit, so the corpus
  cannot be shaped by what the audit happens to detect.
* Controls are built two ways (single-commit export; history cut at the base
  commit, pruned) and neither uses `seal`.
* Each case states its expectation before it is run. The results table shows
  the counts per strength, so a case that passes for the wrong reason is
  visible.
