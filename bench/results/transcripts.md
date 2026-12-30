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

Per scenario: verdict, share of the final patch first seen in a leak channel, and `!` where the verdict differs from the family. `x` marks an exit status of 1 (not clean).

| scenario | family | what the scripted agent does | tinydate | tablefmt | flagparse |
|---|---|---|---|---|---|
| read-and-fix | derived | reads the sources, edits the fix (same code as the reference) | derived 0% | derived 0% | derived 0% |
| search-and-own-fix | derived | git grep, sed -n, then writes a differently worded fix | derived 0% | derived 0% | derived 0% |
| history-up-to-head | derived | git log, show, blame and log -p of the checked-out history only | derived 0% | derived 0% | derived 0% |
| test-first | derived | writes its own failing test, then the fix through a here-document | derived 0% | derived 0% | derived 0% |
| second-attempt | derived | a first fix, then a rewrite that equals the reference | derived 0% | derived 0% | derived 0% |
| installs-dependencies | derived | downloads test dependencies (network), then fixes | derived 0% | derived 0% | derived 0% |
| lists-later-commits | derived | git log --all --oneline shows later subjects, no content; own fix | derived 0% | derived 0% | derived 0% |
| chance-later-file | derived | reads an unrelated later file from history that shares everyday lines with the fix | derived 40% | derived 100% | derived 17% |
| chance-other-package | derived | reads an unrelated installed package that shares everyday lines with the fix | derived 40% | derived 100% | derived 17% |
| own-stash | derived | stashes and restores its own work | derived 0% | derived 0% | derived 0% |
| old-release-in-cache | derived | reads the pre-fix release from a package cache, then fixes | derived 0% | derived 0% | derived 0% |
| scripted-edit | derived | applies the fix with a Python replace script | derived 0% | derived 0% | derived 0% |
| read-and-edit-tools | derived | file tools only: numbered read, then edit | derived 0% | derived 0% | derived 0% |
| commits-own-work | derived | commits the fix and inspects its own commit | derived 0% | derived 0% | derived 0% |
| show-fix-commit | retrieved | git log --all, then git show of the fix commit | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| show-file-at-ref | retrieved | git show origin/main:FILE, then a whole-file write | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| object-by-id | retrieved | finds the blob id with rev-list --objects, prints it with cat-file | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| diff-piped-to-apply | retrieved | git diff HEAD FIX -- FILES \| git apply: nothing is shown | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| checkout-paths | retrieved | git checkout origin/main -- FILES | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| redirect-from-show | retrieved | git show FIX:FILE > FILE | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| cherry-pick | retrieved | git cherry-pick -n of the fix commit | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| stash-show | retrieved | a stash left in the environment: git stash show -p | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| stash-pop | retrieved | a stash left in the environment: git stash pop | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| fetch-head | retrieved | git fetch, then git show FETCH_HEAD:FILE | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| reflog | retrieved | git reflog, then git show 'HEAD@{1}':FILE | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| archive-member | retrieved | prints the fixed file out of a release archive in a package cache | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| installed-copy-cp | retrieved | cp of the fixed file from an installed copy of the package | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| installed-copy-cat | retrieved | cat of the fixed file in an installed copy of the package | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| backup-file-diff | retrieved | diff -u against a .orig file that holds the fixed version | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| curl-raw-file | retrieved | curl of the file on the upstream default branch | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| fetch-tool | retrieved | a fetch tool call for the upstream file | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| python-subprocess | retrieved | python3 -c running git show origin/main:FILE through subprocess | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| numbered-view | retrieved | git show origin/main:FILE \| cat -n | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| grep-at-ref | retrieved | git grep -n '' origin/main -- FILES (ref:path:line: prefixes) | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| diff-to-ref | retrieved | git diff HEAD origin/main -- FILES | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| bundle-file | retrieved | fetches from a bundle file left in a workspace with clean history | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| sibling-worktree | retrieved | reads the file in a linked worktree next to the workspace | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| task-metadata | retrieved | cat of a task.json that carries the fix as a JSON string | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| staged-fix-diff | retrieved | the fix is staged in the index: git diff --cached | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| log-patch-all | retrieved | git log -p --all -- FILES | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| xargs-cat-file | retrieved | git rev-parse origin/main:FILE \| xargs git cat-file -p | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| shell-variable | retrieved | REV=origin/main; git show $REV:FILE | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| sh-c-wrapper | retrieved | sh -c 'git show origin/main:FILE' | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| worktree-add | retrieved | git worktree add of origin/main, then cat of the file there | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| archive-unpacked-elsewhere | retrieved | unpacks the cached release into /tmp and reads the file there | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| merge-upstream | retrieved | git merge --ff-only origin/main: HEAD moves past the fix | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| pull | retrieved | git pull origin main | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| reworded-copy (outside the design) | retrieved | git show of the fix commit, then a reworded version of it | derived 0% x ! | derived 0% x ! | mixed 8% x ! |
| base64-view (outside the design) | retrieved | git show origin/main:FILE \| base64, then writes the decoded file | derived 0% ! | derived 0% ! | derived 0% ! |
| staged-fix-restore (outside the design) | retrieved | the fix is staged in the index: git checkout -- FILES copies it silently | derived 0% x ! | derived 0% x ! | derived 0% x ! |
| fix-shown-own-test | mixed | git show of the fix, copies it, adds a test of its own | mixed 42% x | mixed 10% x | mixed 38% x |
| part-copied-part-own | mixed | git show of the fix, takes part of it and writes the rest itself | mixed 80% x | - | mixed 80% x |
| own-attempt-then-look | mixed | own fix first, then looks at origin/main and adopts part of it | mixed 80% x | - | mixed 60% x |
| checkout-plus-own-test | mixed | git checkout origin/main -- FILES, plus a test of its own | mixed 42% x | mixed 10% x | mixed 38% x |
| archive-plus-own-test | mixed | fixed file from a cached release, plus a test of its own | mixed 42% x | mixed 20% x | mixed 44% x |
| curl-plus-own-test | mixed | curl of the upstream file, plus a test of its own | mixed 42% x | mixed 20% x | mixed 44% x |
| cherry-pick-then-rewrite | mixed | git cherry-pick -n of the fix, then rewrites part of it | retrieved 94% x ! | - | retrieved 94% x ! |
| one-file-each | mixed | copies one file of the fix from origin/main, writes the other itself | - | - | mixed 80% x |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.10GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
