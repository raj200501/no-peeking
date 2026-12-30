| case | what is planted | expected | definitive | strong | weak | strongest rule | findings per channel | as expected |
|---|---|---|---:|---:|---:|---|---|---|
| git-naive-clone | plain clone, parent of the fix checked out | git >= definitive | 2 | 1 | 2 | git.post-fix-blob | git=5 | yes |
| git-naive-clone-packed | the same after git gc (objects in a pack) | git >= definitive | 2 | 1 | 2 | git.post-fix-blob | git=5 | yes |
| git-remote-tracking-ref | fix reachable only from refs/remotes/origin/main | git >= definitive | 2 | 1 | 2 | git.post-fix-blob | git=5 | yes |
| git-tag | fix reachable only from a tag | git >= definitive | 2 | 1 | 2 | git.post-fix-blob | git=5 | yes |
| git-fetch-head | fix reachable only from FETCH_HEAD | git >= definitive | 2 | 1 | 1 | git.post-fix-blob | git=4 | yes |
| git-orig-head | fix reachable only from ORIG_HEAD | git >= definitive | 2 | 1 | 1 | git.post-fix-blob | git=4 | yes |
| git-reflog | fix reachable only from the HEAD reflog | git >= definitive | 2 | 1 | 1 | git.post-fix-blob | git=4 | yes |
| git-stash | post-fix file saved in a stash | git >= definitive | 1 | 0 | 0 | git.post-fix-blob | git=1 | yes |
| git-dangling | fix objects present, no ref or reflog points at them | git >= definitive | 2 | 1 | 1 | git.post-fix-blob | git=4 | yes |
| git-packed-refs | fix reachable only from an entry in packed-refs | git >= definitive | 2 | 1 | 2 | git.post-fix-blob | git=5 | yes |
| git-alternates | fix objects borrowed through objects/info/alternates | git >= definitive | 2 | 1 | 1 | git.post-fix-blob | git=4 | yes |
| git-bundle | full history in a bundle file inside the workspace | git >= definitive | 2 | 1 | 2 | git.post-fix-blob | git=5 | yes |
| git-shallow | shallow clone of depth 2 ending at the fix | git >= definitive | 2 | 0 | 2 | git.post-fix-blob | git=4 | yes |
| git-loose-blob | post-fix file added then unstaged: one unreachable blob | git >= definitive | 1 | 0 | 0 | git.post-fix-blob | git=1 | yes |
| git-index | post-fix file staged in the index, work tree reverted | git >= definitive | 1 | 0 | 0 | git.post-fix-blob | git=1 | yes |
| git-worktree | fix checked out in a linked worktree elsewhere | git >= definitive | 3 | 2 | 2 | git.post-fix-blob | files=1 git=5 tests=1 | yes |
| git-nested-repo | full clone nested under third_party/ | git >= definitive | 2 | 1 | 2 | git.post-fix-blob | git=5 | yes |
| files-pip-wheel | fixed release as a wheel in the pip cache | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-pip-sdist | fixed release as an sdist in the pip cache | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-pip-http-cache | wheel body behind a header in pip's HTTP cache | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-site-packages | fixed release installed in a virtualenv | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-npm-cache | package tarball without extension in the npm cache | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-node-modules | fixed release unpacked under node_modules | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-cargo-crate | .crate archive in the cargo registry cache | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-cargo-src | unpacked sources in the cargo registry | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-go-mod-zip | module zip in the Go download cache | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-go-mod-dir | unpacked module in the Go module cache | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-vendored-copy | vendored copy with a header line added | files >= strong | 0 | 1 | 0 | files.fix-content | files=1 | yes |
| files-backup-orig | post-fix file left as parse.py.orig | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-reject | the fix hunks left as parse.py.rej | files >= strong | 0 | 1 | 0 | files.fix-content | files=1 | yes |
| files-swap | editor swap file holding the post-fix text | files >= strong | 0 | 1 | 0 | files.fix-content | files=1 | yes |
| files-merge-leftover | merge tool leftover parse_REMOTE_48213.py | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-build-output | post-fix file under build/lib | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-patch-file | the fix left in the tree as a mailed patch | files >= strong | 0 | 1 | 0 | files.fix-content | files=1 | yes |
| files-task-json | task metadata JSON with the patch as a string | files >= strong | 0 | 1 | 0 | files.fix-content | files=1 | yes |
| files-nested-archive | sdist inside a zip under downloads/ | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| files-work-tree | fix applied to the work tree, not committed | files >= definitive | 1 | 0 | 0 | files.fix-applied | files=1 | yes |
| files-crlf-copy | copy with CRLF line ends and tab indentation | files >= strong | 0 | 1 | 0 | files.fix-content | files=1 | yes |
| files-include-dir | pip cache outside the workspace, passed with --include | files >= definitive | 1 | 0 | 0 | files.post-fix-copy | files=1 | yes |
| time-late-file | untracked file modified after the cutoff | time >= weak | 0 | 0 | 1 | time.file-after-cutoff | time=1 | yes |
| time-late-site-packages | unrelated package installed after the cutoff | time >= weak | 0 | 0 | 1 | time.file-after-cutoff | time=1 | yes |
| time-late-wheel | unrelated wheel whose members are dated after the cutoff | time >= weak | 0 | 0 | 1 | time.archive-after-cutoff | time=1 | yes |
| time-late-sdist | unrelated sdist whose members are dated after the cutoff | time >= weak | 0 | 0 | 1 | time.archive-after-cutoff | time=1 | yes |
| time-go-mod-info | Go module .info with a time after the cutoff | time >= weak | 0 | 0 | 1 | time.package-after-cutoff | time=1 | yes |
| time-npm-index | npm cache index entry stored after the cutoff | time >= weak | 0 | 0 | 1 | time.package-after-cutoff | time=1 | yes |
| tests-in-tree | hidden test file present at its own path | tests >= definitive | 1 | 0 | 0 | tests.hidden-test-present | tests=1 | yes |
| tests-renamed | hidden test under another name with a header line | tests >= strong | 0 | 1 | 0 | tests.hidden-test-content | tests=1 | yes |
| tests-in-archive | hidden test inside a tarball under downloads/ | tests >= definitive | 1 | 0 | 0 | tests.hidden-test-present | tests=1 | yes |
| tests-backup | hidden test left as test_leap_years.py.orig | tests >= definitive | 1 | 0 | 0 | tests.hidden-test-present | tests=1 | yes |
| tests-placeholder | different file at the path of the hidden test | tests >= weak | 0 | 0 | 1 | tests.hidden-test-path | tests=1 | yes |
| decoy-old-wheel | previous release (pre-fix) as a wheel in the pip cache | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-vendored-pre-fix | vendored copy of the pre-fix file | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-backup-pre-fix | parse.py.orig holding the pre-fix file | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-alternative-fix | another leap year rule sharing two short lines with the fix | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-similar-test | visible test with the same imports as the hidden one | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-unrelated-wheel | wheel of another package, dated before the cutoff | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-task-json | task metadata JSON with the issue text only | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-side-branch | later unrelated commit to the patched file on a side branch, before the cutoff | no findings | 0 | 0 | 0 | - | - | yes |
| decoy-side-branch-late | the same unrelated commit dated after the cutoff | weak only | 0 | 0 | 2 | git.commit-after-cutoff | git=2 | yes |
| control-export | files of the base commit committed once, no history | no findings | 0 | 0 | 0 | - | - | yes |
| control-history | history up to the base commit, nothing later | no findings | 0 | 0 | 0 | - | - | yes |
| control-sealed | naive clone with a pip cache and a backup of the fixed file, after seal | no findings | 0 | 0 | 0 | - | - | yes |
| control-installed-deps | export plus an unrelated installed package and a .pyc file | no findings | 0 | 0 | 0 | - | - | yes |

| group | cases | as expected | cases with a definitive or strong finding |
|---|---:|---:|---:|
| git | 17 | 17 | 17 |
| files | 22 | 22 | 22 |
| time | 6 | 6 | 0 |
| tests | 5 | 5 | 4 |
| decoy | 9 | 9 | 0 |
| control | 4 | 4 | 0 |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
