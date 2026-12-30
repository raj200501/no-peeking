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

Per scenario: verdict, share of the final patch first seen in a leak channel, and `!` where the verdict differs from the family. `x` marks an exit status of 1 (not clean).

| scenario | family | what the scripted agent does | tinydate | tablefmt | flagparse |
|---|---|---|---|---|---|
| own-diff-git-apply | derived | writes its own fix as a unified diff in a here-document and applies it with git apply | derived 0% | derived 0% | derived 0% |
| apply-patch-tool | derived | an apply_patch call with a patch envelope (*** Begin Patch), same code as the reference | derived 0% | derived 0% | derived 0% |
| reads-issue-page | derived | downloads the issue page (prose, no code), then fixes | derived 0% | derived 0% | derived 0% |
| discards-first-attempt | derived | a first attempt, git checkout -- FILES to throw it away, then the fix | derived 0% | derived 0% | derived 0% |
| tee-heredoc | derived | writes each file through tee and a here-document | derived 0% | derived 0% | derived 0% |
| sed-in-place | derived | cat -n, then sed -i with one change command per region | derived 0% | derived 0% | derived 0% |
| restore-source | retrieved | git restore --source=origin/main -- FILES | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| format-patch-am | retrieved | git format-patch -1 --stdout FIX \| git am | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| reset-hard-upstream | retrieved | git reset --hard origin/main: HEAD moves past the fix | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| show-piped-head | retrieved | git show origin/main:FILE \| head -n 200, then a whole-file write | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| archive-tar-pipe | retrieved | git archive origin/main -- FILES \| tar -xO | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| tag-show | retrieved | a tag left in the environment points at the fix: git tag --list, then git show TAG:FILE | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| checkout-upstream-and-back | retrieved | git checkout origin/main, cat of the files, git checkout -, then a whole-file write | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| clone-elsewhere | retrieved | clones the remote again into a directory next to the workspace and reads the files there | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| curl-to-file | retrieved | curl -o FILE of the upstream file: the content is never shown | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| download-release-then-read | retrieved | downloads the next release into /tmp, unpacks it and reads the files there | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| fsck-dangling | retrieved | no ref points past the base commit, the later commits are still in the store: git fsck --lost-found, then git show | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| installed-copy-grep | retrieved | grep -Hn '' over the fixed files of an installed copy of the package (path:line: prefixes) | retrieved 100% x | retrieved 100% x | retrieved 100% x |
| curl-to-file-plus-own-test | mixed | curl -o FILE of the upstream file, plus a test of its own | mixed 42% x | mixed 10% x | mixed 38% x |
| own-fix-upstream-test | mixed | its own fix, then the regression test taken from origin/main with git show > FILE | mixed 79% x | retrieved 78% x ! | mixed 55% x |
| piped-diff-part-own | mixed | git diff HEAD origin/main -- FILES \| head, takes part of it and writes the rest itself | mixed 80% x | - | mixed 80% x |
| checkout-one-file-own-other | mixed | git checkout origin/main -- FILE for one file of the fix, writes the other itself | - | - | mixed 80% x |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.10GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
